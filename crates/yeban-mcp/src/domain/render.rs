//! `yeban_render_master` 的实现：参数校验 **+ 真渲染** [MCP-TOOL-008] [ROAD-M4-005]。

use super::pitch_bandlimit;
use crate::locale::{Locale, Msg};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value};

use yeban_decode::{DecodeError, DecodeOptions, resample_interleaved};
use yeban_model::clip_fade::{ClipFadeInterval, ClipFadeWindow, plan_fade_windows};
use yeban_model::music::{RATCHET_MAX, RATCHET_MIN};
use yeban_model::{
    AssetHash, AudioClipTransform, AutomationTarget, AutomationWriteMode, ClipContent, DeviceKind,
    EntityId, PPQ, PluginBinding, RoutingKind, SampleRate, TrackV3, YebanProjectV1,
};
use yeban_plugin_host::{PluginInstance, PluginState};
use yeban_render::automation::{
    APPLIED_DEVICE_PARAM_NAMES, LaneResidual, TrackGainAutomation, TrackPanAutomation,
    centered_pan_gains, compressing_nodes_with_lanes, device_param_automations,
    forced_insert_instances, lane_key_layouts, macro_cascade_reaches, send_gain_automations,
    track_volume_automation_overrides_static,
};
use yeban_render::dither::{BitDepth, DitherRng, quantize};
use yeban_render::engine_source::{
    ArmedSfzInput, ArmedSfzSample, EngineSourceError, EngineTimbre, EngineTrackSource,
    LaneSplitSource,
};
use yeban_render::inserts::{
    hosted_external_device_indices_for_chain, lane_chain_has_unhandled_dsp,
    project_inserts_with_forced_instances_and_ir, resolve_device_param,
    track_has_unhandled_dsp_for_chain,
};
use yeban_render::loudness::GatedLoudness;
use yeban_render::mastering;
use yeban_render::plugin_effect::PluginEffectSource;
use yeban_render::plugin_source::PluginTrackSource;
use yeban_render::render::{
    AudioSource, BlockContext, InputStage, L1_BLOCK_SIZE, LaneKeyRoute, OutputStage, RenderError,
    RenderOptions, RenderOutput, RenderPlan, SidechainSkip, SilentSource, apply_tail_fade,
    db_to_linear, project_phase_align, track_latencies,
};
pub use yeban_render::rf64::AdmMetadata;
use yeban_render::rf64::{Bext, ContainerKind, ContainerPlan, PcmFormat, write_container};
use yeban_render::rng::{DeterministicDitherRng, dither_rng_for};

use super::error::Fault;
use super::render_clip_math as clip_math;
use super::render_math as math;
use super::sfz;
/// ⭐ 样本读取预算从本模块**转出**一份：分轨（`domain::stems`）与母带必须用同一类型、
pub use super::sfz::SampleLimits;
use super::store;

/// 允许的输出容器/编码。
pub const FORMATS: [&str; 6] = ["wav", "rf64", "bw64", "mp3", "ogg", "flac"];

/// `render_master.outputs[]` 单次批量导出的最大项数：同步调用逐项排队渲染，
/// 有界上限避免无界输入把一次 MCP 请求变成不可预算的长任务。
pub const MAX_RENDER_OUTPUTS: usize = 64;

/// 单个输出路径（`render_master.path` / `outputs[].path`）的最大 Unicode 码点数；
/// 与顶层 `path` 参数 schema 的 `maxLength` 同值。
pub const MAX_OUTPUT_PATH_CHARS: usize = 1024;

/// 批量导出的一项：输出路径 + 可选的 `[startTick, endTick)` 区间。
/// 字段名与顶层单输出参数一致，校验复用同一套 [`parse_tick_argument`] /
/// [`validate_tick_range`] / [`validate_tail_vs_range`]。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderOutputSpec {
    /// 目标输出路径（必填、非空）。
    pub path: PathBuf,
    /// 区间起点 tick（`None` = 工程起点 0）。
    pub start_tick: Option<u64>,
    /// 区间终点 tick（右开；`None` = 本次全程渲染末端）。
    pub end_tick: Option<u64>,
}

impl RenderOutputSpec {
    /// 逐项回执里的请求回显。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "path": self.path.display().to_string(),
            "startTick": self.start_tick,
            "endTick": self.end_tick,
        })
    }
}

/// 批量 `render_master` 的一项规划结果：成功已编码但尚未落盘，或预检/渲染失败。
#[derive(Debug)]
pub enum PreparedRenderOutput {
    /// 已渲染并编码完成，等待 `apply` 原子落盘。
    Ready {
        /// 该项的请求（路径 + 区间）。
        spec: RenderOutputSpec,
        /// 已编码容器字节与实测数字。
        artifact: Box<RenderArtifact>,
        /// 规划/渲染阶段耗时（毫秒，apply 还会累加写盘耗时）。
        duration_ms: f64,
    },
    /// 预检或渲染失败（逐项保留，不吞其他项结果）。
    Failed {
        /// 该项的请求（路径 + 区间）。
        spec: RenderOutputSpec,
        /// 失败原因（结构化的 Fault）。
        fault: Fault,
        /// 失败前耗时（毫秒）。
        duration_ms: f64,
    },
}

/// 毫秒耗时（微秒级小数，便于区分 27–42ms 量级的单次渲染）。
#[must_use]
pub fn elapsed_ms(started: std::time::Instant) -> f64 {
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    (ms * 1000.0).round() / 1000.0
}

/// 交付容器的规范名字：WAV 家族三种来自 [`ContainerKind`]，两种有损编码各占一个
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerName {
    /// 普通 RIFF WAV。
    Riff,
    /// RF64（`ds64` 头）。
    Rf64,
    /// BW64（ETSI BS.2088，可带 ADM）。
    Bw64,
    /// MPEG Layer III。
    Mp3,
    /// Ogg Vorbis。
    Ogg,
    /// 原生 FLAC（24-bit 无损，非 WAV 家族容器）。
    Flac,
}

impl ContainerName {
    /// 回执里的规范字符串（`details().container` / `Debug` 共用）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Riff => "RIFF",
            Self::Rf64 => "RF64",
            Self::Bw64 => "BW64",
            Self::Mp3 => "MP3",
            Self::Ogg => "OGG",
            Self::Flac => "FLAC",
        }
    }

    /// 无损路径从实际写出的 [`ContainerKind`] 映射（可能被 4 GiB 升级改写）。
    #[must_use]
    pub const fn from_kind(kind: ContainerKind) -> Self {
        match kind {
            ContainerKind::Riff => Self::Riff,
            ContainerKind::Rf64 => Self::Rf64,
            ContainerKind::Bw64 => Self::Bw64,
        }
    }
}

/// 母带声道数（规范把 Master 定义为立体声总线；工程模型里没有声道数字段）。
pub const MASTER_CHANNELS: usize = 2;

/// 导出位深：**恒为 24-bit 整数 PCM**（[ARCH-FMT-001] 的内置高质量 TPDF 抖动路径）。
pub const OUTPUT_BIT_DEPTH: u16 = 24;

/// ⭐ `ADR-0030` D2：**分轨（stem）**容器位深 —— 32-bit IEEE 浮点、无抖动。
pub const STEM_BIT_DEPTH: u16 = 32;

/// ⭐ `ADR-0030` D2：容器里的**样本格式**（写进 `fmt ` 的 `audioFormat` 与位深）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleFormat {
    /// 24-bit 整数 PCM ＋ TPDF 抖动 —— `yeban_render_master` / SFZ / 录音的唯一路径。
    Pcm24,
    /// 32-bit IEEE 浮点、**不抖动**（`quantize(_, BitDepth::Float32, _)` 是直通分支，
    Float32,
}

impl SampleFormat {
    /// 写进响应 `bitDepth` 与 `fmt ` chunk 的位深。
    #[must_use]
    pub const fn bit_depth(self) -> u16 {
        match self {
            Self::Pcm24 => OUTPUT_BIT_DEPTH,
            Self::Float32 => STEM_BIT_DEPTH,
        }
    }

    /// 抖动/量化目标（`yeban-render` 的 [`BitDepth`]，唯一入口）。
    const fn quantize_to(self) -> BitDepth {
        match self {
            Self::Pcm24 => BitDepth::Int24,
            Self::Float32 => BitDepth::Float32,
        }
    }
}

/// 归一化目标（满量程）。
pub const NORMALIZE_TARGET: f32 = 1.0;

/// `normalize:true` 的**真峰值天花板**（dBTP）。归一化已主动改增益 ⇒ 不能停在
pub const NORMALIZE_TRUE_PEAK_CEILING_DBTP: f32 = 0.0;

/// 追加 trim 时多留的 0.01 dB，吸收 f32 乘法/真峰值检测器的舍入，
const NORMALIZE_TRUE_PEAK_SAFETY_MARGIN_DB: f32 = 0.01;

/// 在**当前**（已改增益的）浮点母带上按母带口径（16×）测真峰值（dBTP）。
/// 真峰值检测按块检查取消令牌（T-FIX-2016184：16× 真峰值检测是离线导出里
/// 最贵的逐样本环节，长音频可达数秒）。置位时返回 `None`——与“测不出”
/// 同形，调用方凭令牌区分。
fn true_peak_dbtp_of_cancellable(
    sample_rate: u32,
    samples: &[f32],
    cancel: Option<&AtomicBool>,
) -> Option<f32> {
    mastering::measure_interleaved_true_peak_cancellable(sample_rate, samples, cancel)
        .filter(|peak| peak.is_finite())
}

/// 判定"母带达到响度目标"的**容差**（LU, 即 LUFS 上的差）。
pub const TARGET_TOLERANCE_LU: f32 = 0.5;

/// `targetLufs` 的**可接受区间**（LUFS，闭区间）。
pub const TARGET_LUFS_RANGE: [f32; 2] = [-70.0, 0.0];

/// `targetRmsDb` 的**可接受区间**（dBFS，闭区间）。
pub const TARGET_RMS_DB_RANGE: [f32; 2] = [-60.0, 0.0];

/// RMS 伺服的样本峰值上限（dBFS）：增益被它截断时 RMS 可能达不到目标，
/// 此时按未达标响亮失败（与 `targetLufs` 的真峰值上限同一口径数值）。
pub const RMS_SERVO_PEAK_CEILING_DBFS: f32 = -1.0;

/// 判定"母带达到 RMS 目标"的容差（dB）。
pub const TARGET_RMS_TOLERANCE_DB: f32 = 0.5;

/// 判定词表：达标。
pub const VERDICT_PASS: &str = "pass";
/// 判定词表：**未**达标（差值的绝对值超出容差）。
pub const VERDICT_FAIL: &str = "fail";
/// 判定词表：无法测量（纯静音母带，或该采样率上本实现没有核验过的 K 加权系数）。
pub const VERDICT_UNMEASURABLE: &str = "unmeasurable";
/// 判定词表：调用方没有给 `targetLufs`（**默认路径**；只报读数，不做判定）。
pub const VERDICT_NO_TARGET: &str = "noTarget";

/// ⭐ s31：四条判定的**唯一名册**（`outputSchema` 的 `loudness.verdict.enum` 直接引用它，
pub const VERDICT_VALUES: [&str; 4] = [
    VERDICT_PASS,
    VERDICT_FAIL,
    VERDICT_UNMEASURABLE,
    VERDICT_NO_TARGET,
];

/// 响度读数或判定**不可用**时的原因词（进响应 `loudness.measurementNote`）。
pub const NOTE_SILENT_MASTER: &str = "纯静音母带: 门限积分的读数为负无穷, 不是 0 LUFS";
/// 见 [`NOTE_SILENT_MASTER`]；这一条是采样率不在五档核验表里。
pub const NOTE_UNVERIFIED_SAMPLE_RATE: &str =
    "该采样率没有核验过的 K 加权系数 (44.1/48/88.2/96/192 kHz 五档), 拒绝硬套 48 kHz 系数";
/// 见 [`NOTE_SILENT_MASTER`]；这一条是**施加后**才测不出：增益把整段压到绝对门限之下。
pub const NOTE_POST_GAIN_BELOW_ABSOLUTE_GATE: &str =
    "施加增益后整段低于 BS.1770 绝对门限 (−70 LUFS), 复测无读数";

/// 施加的增益是被**哪个约束**定下的（进响应 `loudness.gainBound`）。
pub const BOUND_LOUDNESS_TARGET: &str = "loudnessTarget";
/// 见 [`BOUND_LOUDNESS_TARGET`]；真峰值上限赢了 ⇒ 目标没达到。
pub const BOUND_TRUE_PEAK_CEILING: &str = "truePeakCeiling";
/// 见 [`BOUND_LOUDNESS_TARGET`]；没有约束需要改动样本（增益 0 dB）。
pub const BOUND_NOTHING_TO_DO: &str = "nothingToDo";

/// ⭐ `gainBound` 的**唯一名册**（`outputSchema` 的 `loudness.gainBound.enum` 引用它，
pub const BOUND_VALUES: [&str; 3] = [
    BOUND_LOUDNESS_TARGET,
    BOUND_TRUE_PEAK_CEILING,
    BOUND_NOTHING_TO_DO,
];

/// 未达标的原因分类（进失败报文 `data.reasonKind`；`reason` 恒为
pub const MISS_KIND_TRUE_PEAK_CEILING_BOUND: &str = "truePeakCeilingBound";
/// 见 [`MISS_KIND_TRUE_PEAK_CEILING_BOUND`]；增益已按目标足额施加，复测仍偏离容差
pub const MISS_KIND_POST_GAIN_OUT_OF_TOLERANCE: &str = "postGainOutOfTolerance";
/// 见 [`MISS_KIND_TRUE_PEAK_CEILING_BOUND`]；母带测不出（静音 / 采样率无核验系数），
pub const MISS_KIND_UNMEASURABLE: &str = "unmeasurableMaster";

/// 响度目标**不可达**的原因（进 `loudness.reachability.cause`）。
pub const REACHABILITY_CAUSE_CLIPPER_DRY_BYPASS: &str = "clipperDryBypass";
/// 见 [`REACHABILITY_CAUSE_CLIPPER_DRY_BYPASS`]；没有挂 clipper（或 `mix = 1`），
pub const REACHABILITY_CAUSE_TRUE_PEAK_CEILING: &str = "truePeakCeiling";

/// `loudness.reachability.cause` 的唯一名册。
pub const REACHABILITY_CAUSE_VALUES: [&str; 2] = [
    REACHABILITY_CAUSE_CLIPPER_DRY_BYPASS,
    REACHABILITY_CAUSE_TRUE_PEAK_CEILING,
];

/// `mastering::GainBound` → 响应字符串（[`BOUND_VALUES`] 之一）。
fn gain_bound_name(bound: mastering::GainBound) -> &'static str {
    match bound {
        mastering::GainBound::LoudnessTarget => BOUND_LOUDNESS_TARGET,
        mastering::GainBound::TruePeakCeiling => BOUND_TRUE_PEAK_CEILING,
        mastering::GainBound::NothingToDo => BOUND_NOTHING_TO_DO,
    }
}

/// 单次渲染的帧数上限：1 小时 @ 48 kHz。
pub const MAX_RENDER_FRAMES: u64 = yeban_model::MAX_RENDER_FRAMES;

/// 秒数时长校验的拒绝原因（`durationSeconds` 与工程级
/// `exportEnd.endDurationSeconds` 共用同一口径，T-FIX-2020897）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DurationSecondsRejection {
    /// 非有限或 <= 0。
    NotFiniteOrPositive,
    /// 按采样率换算后不足 1 帧（`round(seconds * sample_rate) == 0`）。
    BelowOneFrame,
    /// 换算帧数超过单次渲染上限 [`MAX_RENDER_FRAMES`]（含溢出为无穷）。
    AboveFrameCap {
        /// 换算得到的帧数（可能为无穷，披露时须先判有限）。
        derived_frames: f64,
    },
}

/// 校验秒数时长并换算帧数：有限且 > 0、至少 1 帧、不超过单次上限。
/// 这是 `durationSeconds`（请求采样率）与 `exportEnd.endDurationSeconds`
/// （工程采样率）唯一的时长校验入口，两处不得各写一份。
pub(crate) fn duration_seconds_frames(
    seconds: f64,
    sample_rate_hz: u32,
) -> Result<u64, DurationSecondsRejection> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err(DurationSecondsRejection::NotFiniteOrPositive);
    }
    let derived_frames = (seconds * f64::from(sample_rate_hz)).round();
    if derived_frames < 1.0 {
        return Err(DurationSecondsRejection::BelowOneFrame);
    }
    if derived_frames > MAX_RENDER_FRAMES as f64 {
        return Err(DurationSecondsRejection::AboveFrameCap { derived_frames });
    }
    Ok(derived_frames as u64)
}

/// 单次渲染显式 `threads` 上限（与 GUI 并行核数设置 0..=64 同口径）；
/// 超限钳位并产出 `threadsClamped` warning，绝不原样透传/回显。
pub const MAX_RENDER_THREADS: usize = 64;

/// 源节点没有可识别名字时的文件名 stem。
pub const DEFAULT_STEM: &str = "master";

/// 音频源种类（响应 `sources[].kind`）：只有 MIDI 片段的源。
pub const SOURCE_KIND: &str = "engine-instrument";

/// 音频源种类：只有音频片段的源。
pub const AUDIO_SOURCE_KIND: &str = "audio-clip";

/// 音频源种类：MIDI 片段与音频片段**都有**的源。
pub const MIXED_SOURCE_KIND: &str = "engine-instrument+audio-clip";

/// 音频源种类：既没有音符也没有可渲染的音频片段（静音源）。
pub const SILENT_SOURCE_KIND: &str = "silent";

/// 音频源种类：冻结轨的烘焙 PCM（T-FIX-2020556，内容已烘焙、混音仍实时）。
pub const FROZEN_SOURCE_KIND: &str = "frozen-bake";

/// 音频源种类：⭐ `TrackV3.sampler` 绑定的**采样器音源**（`#221`）。
pub const SAMPLER_SOURCE_KIND: &str = "sfz-sampler";

/// 音频源种类：采样器音符与音频片段**都有**的源。
pub const SAMPLER_MIXED_SOURCE_KIND: &str = "sfz-sampler+audio-clip";

/// 音频源种类：⭐ 宿主插件乐器（ADR-0069）：带绑定且加载成功的非旁通外部乐器轨。
pub const PLUGIN_SOURCE_KIND: &str = "plugin-instrument";

/// 音频源种类：插件音符与音频片段**都有**的源。
pub const PLUGIN_MIXED_SOURCE_KIND: &str = "plugin-instrument+audio-clip";

/// ⭐ `#243`：**音量自动化的读数块**（`data.automation`）与上面的 `unsupported`
pub const KNOWN_UNSUPPORTED_KEYS: [&str; 8] = [
    "audioClips",
    "automationLanes",
    "busTrackClips",
    "deviceChainDsp",
    "externalPlugins",
    "noteLyrics",
    "sidechainRouting",
    "sfzAmplitude",
];

/// 资产字节的只读提供者（`ARCH-SEC-003` 的 `assets/{sha256}` 会话 CAS 池）。
pub trait AssetStore {
    /// 取一份资产的原始字节；池里没有它时返回 `None`。
    fn asset(&self, hash: &AssetHash) -> Option<&[u8]>;
}

impl AssetStore for BTreeMap<AssetHash, Vec<u8>> {
    fn asset(&self, hash: &AssetHash) -> Option<&[u8]> {
        self.get(hash).map(Vec::as_slice)
    }
}

/// `yeban_render_master.automationDetail`：`data.automation.tracks` 的返回粒度。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutomationDetail {
    /// 缺省：只保留未成功应用的 lanes，已成功应用的逐轨详情折叠并在 `detailHint` 指明取回方式。
    #[default]
    Summary,
    /// 全量逐轨逐 lane 详情（旧行为）。
    Full,
}

impl AutomationDetail {
    /// 响应回显 / schema 用的稳定名字。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Full => "full",
        }
    }
}

/// 一次已校验的渲染请求（**还没有渲染**）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderRequest {
    /// 输出格式下标（[`FORMATS`]）。
    pub format_index: usize,
    /// 采样率（模型层枚举）。
    pub sample_rate: SampleRate,
    /// 是否做峰值归一化。
    pub normalize: bool,
    /// ⭐ `#252`：显式总帧数（`None` = 按工程末端推导 ＝ **默认路径**）。
    pub frames: Option<u64>,
    /// ⭐ `#252`：调用方给的显式时长（秒）的 `f64` 位型。
    pub duration_seconds_bits: Option<u64>,
    /// 响度目标（LUFS）；`None` = **只报读数、不做判定**（也是默认路径）。
    pub target_lufs_bits: Option<u32>,
    /// RMS 目标（dBFS）；`None` = 只报实测 RMS、不施加增益。与 `targetLufs` 互斥。
    pub target_rms_db_bits: Option<u32>,
    /// 交付声道数：2 = 立体声（缺省），1 = `(L+R)/2` 下混单声道。
    pub channels: u8,
    /// ⭐ C-1 遗留（2026-11-15，Wang 批准开入口）：`masteringClipper` 实参 —— 响度
    pub mastering_clipper_bits: Option<[u32; 6]>,
    /// 可选母带前瞻真峰值砖墙限幅器参数位（threshold/ceiling/release/lookahead/true_peak）。
    pub mastering_limiter_bits: Option<[u32; 5]>,
    /// 显式输出路径（`None` = 按缺省规则从工程路径派生）。
    pub path: Option<PathBuf>,
    /// ⭐ `ADR-0020`：是否额外报**逐轨贡献**（默认 `false`）。
    pub contributions: bool,
    /// ⭐ 审评 2026-10-31（P1-1）：实际生效的渲染线程数（已钳到 [`MAX_RENDER_THREADS`]；
    /// `None` = 缺省路径）。
    pub threads: Option<usize>,
    /// 调用方原样请求的 `threads`（用于钳位披露；`None` = 未给）。
    pub threads_requested: Option<u64>,
    /// ⭐ `ADR-0030` D2：容器**样本格式**（母带 = [`SampleFormat::Pcm24`]，分轨 = `Float32`）。
    pub sample_format: SampleFormat,
    /// ⭐ 本次渲染的**样本读取预算**（`yeban_render_master.maxSampleFiles` /
    pub sample_limits: sfz::SampleLimits,
    /// ⭐ 部分渲染区间起点（tick；`None` = 工程起点 0）。
    pub start_tick: Option<u64>,
    /// ⭐ 部分渲染区间终点（tick，不含；`None` = 本次全程渲染的末端）。
    pub end_tick: Option<u64>,
    /// section 寻址时的 `(id, name)` 回显（ISS-MY9ZPVUY-F1C0BF）。
    pub section: Option<(yeban_model::EntityId, String)>,
    /// ⭐ BW64 ADM 元数据块（`axml` / `bxml` / `sxml` / `chna`）。
    pub adm: AdmMetadata,
    /// REQ-08：目标真峰值上限（dBTP，f32 位型；与 `targetLufs` 同给时启用多轮前级对齐）。
    pub target_true_peak_db_bits: Option<u32>,
    /// REQ-08：目标响度容差（LU，f32 位型；多轮模式缺省 0.05）。
    pub tolerance_lu_bits: Option<u32>,
    /// REQ-08：多轮前级对齐最大轮数（1..=8，多轮模式缺省 3）。
    pub max_passes: Option<u32>,
    /// REQ-11：母带前级自动余量目标峰值（dBFS，f32 位型）。
    pub auto_headroom_peak_db_bits: Option<u32>,
    /// REQ-14：是否旁通全部补偿/校声设备（默认 false）。
    pub disable_corrections: bool,
    /// Optional hot-mix limiter matching GUI default policy (default false: explicit-only).
    pub auto_limiter: bool,
    /// P0-3: Extra tail extension in seconds (`0.0..=30.0`, f64 bits).
    pub tail_seconds_bits: Option<u64>,
    /// P0-3: Silent pre-roll duration in seconds (`0.0..=10.0`, f64 bits; defaults to `2.0` when `startTick > 0`).
    pub pre_roll_seconds_bits: Option<u64>,
    /// 自动化读数粒度：缺省 `summary`（省略已应用逐轨详情）；`full` 取回全量。
    pub automation_detail: AutomationDetail,
}

impl RenderRequest {
    /// 输出格式字符串。
    #[must_use]
    pub fn format(&self) -> &'static str {
        FORMATS.get(self.format_index).copied().unwrap_or("wav")
    }

    /// 响度目标（LUFS）；`None` = 未请求判定。
    #[must_use]
    pub fn target_lufs(&self) -> Option<f32> {
        self.target_lufs_bits.map(f32::from_bits)
    }

    /// RMS 目标（dBFS）；`None` = 未请求 RMS 伺服。
    #[must_use]
    pub fn target_rms_db(&self) -> Option<f32> {
        self.target_rms_db_bits.map(f32::from_bits)
    }

    /// 交付声道数（1 或 2）。
    #[must_use]
    pub const fn output_channels(&self) -> usize {
        self.channels as usize
    }

    /// REQ-08：目标真峰值上限（dBTP）。
    #[must_use]
    pub fn target_true_peak_db(&self) -> Option<f32> {
        self.target_true_peak_db_bits.map(f32::from_bits)
    }

    /// REQ-08：目标响度容差（LU）。
    #[must_use]
    pub fn tolerance_lu(&self) -> Option<f32> {
        self.tolerance_lu_bits.map(f32::from_bits)
    }

    /// REQ-11：母带前级自动余量目标峰值（dBFS）。
    #[must_use]
    pub fn auto_headroom_peak_db(&self) -> Option<f32> {
        self.auto_headroom_peak_db_bits.map(f32::from_bits)
    }

    /// REQ-08：是否显式启用了多轮母带前级自动对齐。
    #[must_use]
    pub const fn has_master_alignment_options(&self) -> bool {
        self.target_true_peak_db_bits.is_some()
            || self.tolerance_lu_bits.is_some()
            || self.max_passes.is_some()
    }

    /// `masteringClipper` 实参还原（位型 → 参数）；`None` = 没给（施加级不挂削波段）。
    #[must_use]
    pub fn mastering_clipper(&self) -> Option<mastering::ClipperParams> {
        self.mastering_clipper_bits
            .map(|bits| mastering::ClipperParams {
                drive_db: f32::from_bits(bits[0]),
                ceiling_db: f32::from_bits(bits[1]),
                knee_db: f32::from_bits(bits[2]),
                mix: f32::from_bits(bits[3]),
                oversample: f32::from_bits(bits[4]),
                curve: f32::from_bits(bits[5]),
                trim_db: 0.0,
            })
    }

    /// 调用方显式指定的母带砖墙限幅器参数；`None` = 未显式指定。
    #[must_use]
    pub fn mastering_limiter(&self) -> Option<mastering::LimiterParams> {
        self.mastering_limiter_bits
            .map(|bits| mastering::LimiterParams {
                threshold_db: f32::from_bits(bits[0]),
                ceiling_db: f32::from_bits(bits[1]),
                release_ms: f32::from_bits(bits[2]),
                lookahead: f32::from_bits(bits[3]),
                true_peak: f32::from_bits(bits[4]),
            })
    }

    /// 实际生效的砖墙限幅器参数：显式 `masteringLimiter` 优先；否则在 `autoLimiter: true` 且启用了
    /// `targetLufs` / `targetRmsDb` 响度伺服时，自动挂接真峰值砖墙限幅器与伺服闭环联动。
    #[must_use]
    pub fn effective_mastering_limiter(&self) -> Option<mastering::LimiterParams> {
        if let Some(params) = self.mastering_limiter() {
            return Some(params);
        }
        if self.auto_limiter && (self.target_lufs().is_some() || self.target_rms_db().is_some()) {
            let ceiling_db = if self.target_lufs().is_some() {
                self.target_true_peak_db()
                    .unwrap_or(mastering::DEFAULT_TRUE_PEAK_CEILING_DBTP)
            } else {
                -0.1
            };
            return Some(mastering::LimiterParams {
                threshold_db: ceiling_db,
                ceiling_db,
                release_ms: 60.0,
                lookahead: 48.0,
                true_peak: 1.0,
            });
        }
        None
    }

    /// ⭐ `#252`：调用方给的显式时长（秒）；`None` = 没给 `durationSeconds`。
    #[must_use]
    pub fn duration_seconds(&self) -> Option<f64> {
        self.duration_seconds_bits.map(f64::from_bits)
    }

    /// ⭐ `#252`：这次请求的帧数从哪来（回显用：`"frames"` / `"durationSeconds"` /
    #[must_use]
    pub fn frames_source(&self) -> &'static str {
        match (self.frames.is_some(), self.duration_seconds_bits.is_some()) {
            (false, false) => "projectEnd",
            (true, true) => "durationSeconds",
            (true, false) => "frames",
            (false, true) => "projectEnd",
        }
    }

    /// 是否请求了部分渲染区间（`startTick` / `endTick` 任意一个给了）。
    #[must_use]
    pub fn has_render_range(&self) -> bool {
        self.start_tick.is_some() || self.end_tick.is_some()
    }

    /// 诚实描述这次请求（`dryRun` 与响应共用的 `request` 字段）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "format": self.format(),
            "sampleRate": self.sample_rate.hz(),
            "normalize": self.normalize,
            "frames": self.frames,
            "durationSeconds": self.duration_seconds(),
            "framesSource": self.frames_source(),
            "startTick": self.start_tick,
            "endTick": self.end_tick,
            "tailSeconds": self.tail_seconds_bits.map(f64::from_bits),
            "preRollSeconds": self.pre_roll_seconds_bits.map(f64::from_bits),
            "targetLufs": self.target_lufs(),
            "targetRmsDb": self.target_rms_db(),
            "masteringClipper": self.mastering_clipper().map(mastering_clipper_value),
            "masteringLimiter": self.mastering_limiter().map(mastering_limiter_value),
            "targetToleranceLu": if self.target_lufs_bits.is_some() {
                Some(self.tolerance_lu().unwrap_or(TARGET_TOLERANCE_LU))
            } else {
                None
            },
            "truePeakCeilingDbtp": if self.target_lufs_bits.is_some() {
                Some(
                    self.target_true_peak_db()
                        .unwrap_or(mastering::DEFAULT_TRUE_PEAK_CEILING_DBTP),
                )
            } else {
                None
            },
            "path": self.path.as_ref().map(|path| path.display().to_string()),
            "pathRule": if self.path.is_some() {
                "显式 path 参数"
            } else {
                "<工程文件 stem>.master.<format>, 与工程同目录"
            },
            "bitDepth": self.sample_format.bit_depth(),
            "channels": self.channels,
            "contributions": self.contributions,
            "automationDetail": self.automation_detail.as_str(),
            "threads": self.threads,
            "threadsRequested": self.threads_requested,
            "sampleLimits": self.sample_limits.to_value(),
            "autoLimiter": self.auto_limiter,
            "limiterPolicy": if self.mastering_limiter().is_some() {
                "brickwall-explicit"
            } else if self.auto_limiter {
                "auto-if-hot"
            } else {
                "explicit-only"
            },
        })
    }

    /// 解析输出路径（确定性；`dryRun` 与真调用共用）。
    pub fn output_path(&self, project_path: &Path) -> Result<PathBuf, Fault> {
        if let Some(path) = &self.path {
            if path.as_os_str().is_empty() {
                return Err(Fault::invalid_param_msg("`path` 不能是空字符串"));
            }
            return Ok(path.clone());
        }
        let stem = project_path
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .filter(|stem| !stem.is_empty())
            .unwrap_or(DEFAULT_STEM);
        Ok(store::parent_dir(project_path)
            .join(math::default_output_file_name(stem, self.format())))
    }

    /// 批量 `outputs[index]` 的逐项请求：复用同一份 RenderRequest 全局参数，
    /// 只覆盖 `path` / `startTick` / `endTick`，并复用区间与 `tailSeconds` 互斥校验。
    pub fn with_output(
        &self,
        output: &RenderOutputSpec,
        index: usize,
        locale: Locale,
    ) -> Result<Self, Fault> {
        if output.path.as_os_str().is_empty() {
            return Err(Fault::invalid_param(
                format!("`outputs[{index}].path` 不能是空字符串"),
                serde_json::json!({
                    "field": format!("outputs[{index}].path"),
                    "index": index,
                    "reason": "renderOutputsInvalidPath",
                    "maxOutputs": MAX_RENDER_OUTPUTS,
                }),
            ));
        }
        validate_tick_range(output.start_tick, output.end_tick, Some(index), locale)?;
        validate_tail_vs_range(
            self.tail_seconds_bits,
            output.start_tick,
            output.end_tick,
            Some(index),
        )?;
        let mut request = self.clone();
        request.path = Some(output.path.clone());
        request.start_tick = output.start_tick;
        request.end_tick = output.end_tick;
        Ok(request)
    }
}

/// 母带的**实测**响度 + 对目标的判定（进响应 `data.loudness`）。
fn mastering_clipper_value(params: mastering::ClipperParams) -> Value {
    serde_json::json!({
        "driveDb": params.drive_db,
        "ceilingDb": params.ceiling_db,
        "kneeDb": params.knee_db,
        "mix": params.mix,
        "oversample": params.oversample,
        "curve": params.curve,
    })
}

fn mastering_limiter_value(params: mastering::LimiterParams) -> Value {
    serde_json::json!({
        "thresholdDb": params.threshold_db,
        "ceilingDb": params.ceiling_db,
        "releaseMs": params.release_ms,
        "lookahead": params.lookahead,
        "truePeak": params.true_peak >= 0.5,
    })
}

/// 母带的**实测** RMS + 对 `targetRmsDb` 目标的判定（进响应 `data.rms`）。
///
/// 口径：交付声道布局（立体声交织全样本 / 单声道下混后全样本）的
/// `20·log10(sqrt(mean(x^2)))` dBFS，抖动/量化前的浮点母带。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RmsReport {
    /// 调用方给的 RMS 目标（dBFS）；`None` = 只报读数。
    pub target_rms_db: Option<f32>,
    /// RMS 伺服施加增益**前**的实测 RMS（dBFS）；静音为 `None`。
    pub measured_rms_dbfs: Option<f32>,
    /// 交付信号的实测 RMS（dBFS）；静音为 `None`。
    pub achieved_rms_dbfs: Option<f32>,
    /// RMS 伺服实际施加的增益（dB）；没给目标时为 0。
    pub applied_gain_db: f32,
    /// 增益被哪个约束定下：`"rmsTarget"` / `"peakCeiling"` / `"none"`。
    pub gain_bound: &'static str,
    /// 交付声道数（1 或 2）。
    pub channels: usize,
    /// lossy 头部衰减量（dB，负值）；未触发衰减为 `None`。
    /// `achieved_rms_dbfs` 是衰减**后**的交付口径，`target_rms_db` 判定在衰减前，
    /// 故 lossy 文件 RMS 可低于目标，差额即此值。
    pub lossy_attenuation_db: Option<f32>,
}

impl RmsReport {
    /// 响应 `data.rms` 的 JSON 形状。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "targetRmsDb": self.target_rms_db,
            "measuredRmsDbfs": json_f32(self.measured_rms_dbfs),
            "achievedRmsDbfs": json_f32(self.achieved_rms_dbfs),
            "appliedGainDb": (f64::from(self.applied_gain_db) * 1000.0).round() / 1000.0,
            "gainBound": self.gain_bound,
            "peakCeilingDbfs": RMS_SERVO_PEAK_CEILING_DBFS,
            "toleranceDb": TARGET_RMS_TOLERANCE_DB,
            "channels": self.channels,
            "lossyAttenuationDb": json_f32(self.lossy_attenuation_db),
            "basis": "交付声道布局全样本 RMS (20*log10(sqrt(mean(x^2)))) dBFS, 抖动/量化前浮点母带; channels=1 时为 (L+R)/2 下混后口径; achievedRmsDbfs 为 lossy 头部衰减后交付口径 (衰减量见 lossyAttenuationDb 与 warning lossyHeadroomAttenuated.attenuationDb), targetRmsDb 判定在衰减前, 故 lossy 文件 RMS 可低于目标",
        })
    }
}

/// 全样本 RMS（dBFS）；空/全零返回 `None`。
fn rms_dbfs_of(samples: &[f32]) -> Option<f32> {
    if samples.is_empty() {
        return None;
    }
    let sum_sq: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
    let mean = sum_sq / samples.len() as f64;
    if mean <= 0.0 || !mean.is_finite() {
        return None;
    }
    Some((10.0 * mean.log10()) as f32)
}

/// 母带的**实测**响度 + 对目标的判定（进响应 `data.loudness`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoudnessTarget {
    /// 调用方给的目标（LUFS）；`None` = 默认路径（只报读数）。
    pub target_lufs: Option<f32>,
    /// 容差（LU）。
    pub tolerance_lu: f32,
    /// 实测的**门限积分**响度（LUFS）；测不出时 `None`。
    pub measured_lufs: Option<f32>,
    /// 尺度不变参考读数（LUFS；仅相对门限 −10 LU、无绝对门限，供短音效增益对齐）；
    /// 与 `measured_lufs` 同遍 K 加权扫描得到，`measured_lufs` 仍为标准 BS.1770-4 值。
    pub scale_invariant_integrated_lufs: Option<f32>,
    /// `measured − target`（LU）；两者有一缺就 `None`。
    pub delta_lu: Option<f32>,
    /// 判定（[`VERDICT_PASS`] / [`VERDICT_FAIL`] / [`VERDICT_UNMEASURABLE`] /
    pub verdict: &'static str,
    /// 测不出读数时的原因（[`NOTE_SILENT_MASTER`] / [`NOTE_UNVERIFIED_SAMPLE_RATE`]）。
    pub measurement_note: Option<&'static str>,
    /// ⭐ 实际施加的增益（dB）；`None` = 没给目标（**没有施加级**）。
    pub applied_gain_db: Option<f32>,
    /// 定下增益的约束（[`BOUND_LOUDNESS_TARGET`] / [`BOUND_TRUE_PEAK_CEILING`] /
    pub gain_bound: Option<&'static str>,
    /// 施加**之前**的实测（LUFS）；仅给了目标且施加前测得出时有值。
    pub before_gain_lufs: Option<f32>,
    /// 施加时的真峰值上限（dBTP）；仅给了目标时有值（本工具没有上限参数，
    pub true_peak_ceiling_dbtp: Option<f32>,
    /// ⭐ C-1 遗留：本次施加级挂的软削波段（回显**请求**的已校验参数，与
    pub mastering_clipper: Option<mastering::ClipperParams>,
    /// 实际生效的母带砖墙限幅器参数。
    pub mastering_limiter: Option<mastering::LimiterParams>,
    /// ⭐ clipper 削掉的 crest（dB；口径 = 真峰值 − 积分响度，施加前 − clipper 后，
    pub crest_reduction_db: Option<f32>,
    /// ⭐ **可达响度上限**（LUFS）：在当前 clipper 参数与真峰值上限下，把真峰值正好
    pub reachable_lufs: Option<f32>,
}

/// 当前参数下的**可达响度上限**（LUFS）：`ceiling − 复测 crest`。
fn reachable_lufs_from(outcome: &mastering::NormalizeOutcome, ceiling: f32) -> Option<f32> {
    if !ceiling.is_finite()
        || !outcome.after.integrated_is_measurable()
        || !outcome.after.true_peak_dbtp.is_finite()
    {
        return None;
    }
    let crest = outcome.after.true_peak_dbtp - outcome.after.integrated_lufs;
    let reachable = ceiling - crest;
    reachable.is_finite().then_some(reachable)
}

impl LoudnessTarget {
    /// 测一段**抖动/量化之前**的浮点母带，并对目标判定。
    #[must_use]
    pub fn measure(
        sample_rate: u32,
        channels: usize,
        samples: &[f32],
        target: Option<f32>,
    ) -> Self {
        let (measured_lufs, scale_invariant_integrated_lufs, measurement_note) = {
            let readings_opt = match channels {
                1 => GatedLoudness::integrated_mono_readings_at(sample_rate as f32, samples),
                MASTER_CHANNELS => GatedLoudness::integrated_interleaved_stereo_readings_at(
                    sample_rate as f32,
                    samples,
                ),
                _ => None,
            };
            match readings_opt {
                Some(readings) if readings.integrated_lufs.is_finite() => {
                    let scale = readings
                        .scale_invariant_integrated_lufs
                        .is_finite()
                        .then_some(readings.scale_invariant_integrated_lufs);
                    (Some(readings.integrated_lufs), scale, None)
                }
                Some(_) => (None, None, Some(NOTE_SILENT_MASTER)),
                None => (None, None, Some(NOTE_UNVERIFIED_SAMPLE_RATE)),
            }
        };
        let (delta_lu, verdict) = match (target, measured_lufs) {
            (None, _) => (None, VERDICT_NO_TARGET),
            (Some(_), None) => (None, VERDICT_UNMEASURABLE),
            (Some(want), Some(got)) => {
                let delta = got - want;
                let verdict = if delta.abs() <= TARGET_TOLERANCE_LU {
                    VERDICT_PASS
                } else {
                    VERDICT_FAIL
                };
                (Some(delta), verdict)
            }
        };
        Self {
            target_lufs: target,
            tolerance_lu: TARGET_TOLERANCE_LU,
            measured_lufs,
            scale_invariant_integrated_lufs,
            delta_lu,
            verdict,
            measurement_note,
            applied_gain_db: None,
            gain_bound: None,
            before_gain_lufs: None,
            true_peak_ceiling_dbtp: None,
            mastering_clipper: None,
            mastering_limiter: None,
            crest_reduction_db: None,
            reachable_lufs: None,
        }
    }

    /// ⭐ 给了 `targetLufs` 时的构造：吃 [`mastering::ExportPreset::apply`] 的结果
    #[must_use]
    pub fn from_apply(target: f32, outcome: Option<mastering::NormalizeOutcome>) -> Self {
        let ceiling = mastering::DEFAULT_TRUE_PEAK_CEILING_DBTP;
        let Some(outcome) = outcome else {
            return Self {
                target_lufs: Some(target),
                tolerance_lu: TARGET_TOLERANCE_LU,
                measured_lufs: None,
                scale_invariant_integrated_lufs: None,
                delta_lu: None,
                verdict: VERDICT_UNMEASURABLE,
                measurement_note: Some(NOTE_UNVERIFIED_SAMPLE_RATE),
                applied_gain_db: Some(0.0),
                gain_bound: Some(BOUND_NOTHING_TO_DO),
                before_gain_lufs: None,
                true_peak_ceiling_dbtp: Some(ceiling),
                mastering_clipper: None,
                mastering_limiter: None,
                crest_reduction_db: None,
                reachable_lufs: None,
            };
        };
        let before = outcome
            .before
            .integrated_is_measurable()
            .then_some(outcome.before.integrated_lufs);
        let after = outcome
            .after
            .integrated_is_measurable()
            .then_some(outcome.after.integrated_lufs);
        let base = Self {
            target_lufs: Some(target),
            tolerance_lu: TARGET_TOLERANCE_LU,
            measured_lufs: after,
            scale_invariant_integrated_lufs: None,
            delta_lu: None,
            verdict: VERDICT_UNMEASURABLE,
            measurement_note: None,
            applied_gain_db: Some(outcome.gain_db),
            gain_bound: Some(gain_bound_name(outcome.bound)),
            before_gain_lufs: before,
            true_peak_ceiling_dbtp: Some(ceiling),
            mastering_clipper: None,
            mastering_limiter: None,
            crest_reduction_db: Some(outcome.crest_reduction_db),
            reachable_lufs: reachable_lufs_from(&outcome, ceiling),
        };
        if before.is_none() {
            return Self {
                measurement_note: Some(NOTE_SILENT_MASTER),
                ..base
            };
        }
        match after {
            Some(got) => {
                let delta = got - target;
                Self {
                    delta_lu: Some(delta),
                    verdict: if delta.abs() <= TARGET_TOLERANCE_LU {
                        VERDICT_PASS
                    } else {
                        VERDICT_FAIL
                    },
                    ..base
                }
            }
            None => Self {
                verdict: VERDICT_FAIL,
                measurement_note: Some(NOTE_POST_GAIN_BELOW_ABSOLUTE_GATE),
                ..base
            },
        }
    }

    /// 未达标的**原因分类**（[`MISS_KIND_*`]）；达标 / 没给目标时 `None`。
    #[must_use]
    pub fn miss_kind(&self) -> Option<&'static str> {
        match self.verdict {
            VERDICT_UNMEASURABLE => Some(MISS_KIND_UNMEASURABLE),
            VERDICT_FAIL if self.gain_bound == Some(BOUND_TRUE_PEAK_CEILING) => {
                Some(MISS_KIND_TRUE_PEAK_CEILING_BOUND)
            }
            VERDICT_FAIL => Some(MISS_KIND_POST_GAIN_OUT_OF_TOLERANCE),
            _ => None,
        }
    }

    /// 进响应的 JSON 形状（`null` 而不是 `Infinity`／`NaN` —— 两者都不是合法 JSON）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "targetLufs": self.target_lufs,
            "toleranceLu": self.tolerance_lu,
            "measuredIntegratedLufs": json_f32(self.measured_lufs),
            "deltaLu": json_f32(self.delta_lu),
            "verdict": self.verdict,
            "measured": self.measured_lufs.is_some(),
            "measurementNote": self.measurement_note,
            "appliedGainDb": json_f32(self.applied_gain_db),
            "gainBound": self.gain_bound,
            "beforeGainLufs": json_f32(self.before_gain_lufs),
            "truePeakCeilingDbtp": json_f32(self.true_peak_ceiling_dbtp),
            "masteringClipper": self.mastering_clipper.map(mastering_clipper_value),
            "masteringLimiter": self.mastering_limiter.map(mastering_limiter_value),
            "crestReductionDb": json_f32(self.crest_reduction_db),
            "reachableIntegratedLufs": json_f32(self.reachable_lufs),
            "reachability": self.reachability(),
            "algorithm": "ITU-R BS.1770-4 (K-weighted, gated integrated: Γa = −70 LUFS, Γr = −10 LU)",
            "implementation": "yeban-dsp::loudness::GatedLoudness (与 yeban_query_engine_state 的 integratedLufs 同一计量器)",
            "specId": "ARCH-UI-002",
            "specSilentOnTolerance": true,
        })
    }

    /// 目标是否**物理上不可达**，以及为什么、怎么办（进 `loudness.reachability`）。
    #[must_use]
    pub fn reachability(&self) -> Value {
        let (Some(target), Some(reachable)) = (self.target_lufs, self.reachable_lufs) else {
            return Value::Null;
        };
        let shortfall_db = target - reachable;
        if shortfall_db <= self.tolerance_lu {
            return Value::Null;
        }
        let ceiling = self.true_peak_ceiling_dbtp.unwrap_or(f32::NAN);
        let crest_db = ceiling - reachable;
        let mix = self.mastering_clipper.map_or(1.0, |params| params.mix);
        let dry_bypass = mix < 1.0;
        let cause = if dry_bypass {
            REACHABILITY_CAUSE_CLIPPER_DRY_BYPASS
        } else {
            REACHABILITY_CAUSE_TRUE_PEAK_CEILING
        };
        let message = if dry_bypass {
            format!(
                "目标 {target} LUFS 在当前参数下**不可达**: masteringClipper.mix = {mix} 把 {:.0}% 的\
                 干声混回来, 而干声**绕过**削波器、保留原来的真峰值 —— 削波器降下的 crest 被按比例\
                 撤销, 真峰值上限 {ceiling} dBTP 只放行到 {reachable} LUFS (差 {shortfall_db} LU)。\
                 ⚠ mix 不只是音质旋钮, 它是**响度可达性开关**",
                (1.0 - mix) * 100.0
            )
        } else {
            format!(
                "目标 {target} LUFS 在当前参数下**不可达**: 真峰值上限 {ceiling} dBTP 配当前 crest \
                 ({crest_db} dB) 只放行到 {reachable} LUFS (差 {shortfall_db} LU); \
                 提响度必须先降 crest 或抬上限"
            )
        };
        let mut remedies: Vec<Value> = Vec::new();
        if dry_bypass {
            remedies.push(Value::from(
                "把 masteringClipper.mix 设为 1 (全湿: 干声不再绕过削波器, 削波器才能真正决定峰值)",
            ));
        }
        remedies.push(Value::from(format!(
            "把 targetLufs 降到 {reachable:.1} LUFS 或更低"
        )));
        remedies.push(Value::from(
            "先降低混音峰值 / crest (总线压缩、EQ 或降鼓组电平) 后重试",
        ));
        serde_json::json!({
            "targetLufs": target,
            "reachableIntegratedLufs": json_f32(Some(reachable)),
            "shortfallDb": json_f32(Some(shortfall_db)),
            "cause": cause,
            "clipperMix": json_f32(self.mastering_clipper.map(|params| params.mix)),
            "truePeakCeilingDbtp": json_f32(self.true_peak_ceiling_dbtp),
            "message": message,
            "remedies": remedies,
        })
    }

    /// **判定未通过**时的带内错误（`RENDER_FAILED`，`ADR-0001` D25 里既有的 20 值之一）。
    #[must_use]
    pub fn failure(&self) -> Fault {
        let target = self.target_lufs.unwrap_or(f32::NAN);
        let kind = self
            .miss_kind()
            .unwrap_or(MISS_KIND_POST_GAIN_OUT_OF_TOLERANCE);
        let gain = self.applied_gain_db.unwrap_or(0.0);
        let shortfall_db = match (self.before_gain_lufs, self.target_lufs) {
            (Some(before), Some(want)) => (want - before) - gain,
            _ => 0.0,
        };
        let suggested_trim_db = if kind == MISS_KIND_TRUE_PEAK_CEILING_BOUND {
            Some(math::suggested_trim_db(shortfall_db))
        } else {
            None
        };
        let mix_hint = match self.mastering_clipper {
            Some(params) if params.mix < 1.0 => format!(
                "; 且 masteringClipper.mix = {} 把 {:.0}% 的干声混了回来 —— 干声绕过削波器、\
                 保留原来的真峰值, 这正是上限放不出增益的原因; 把 mix 设为 1 通常能直接解开",
                params.mix,
                (1.0 - params.mix) * 100.0
            ),
            Some(_) => String::new(),
            None => "; 未给 masteringClipper: 加 masteringClipper 削波段把真峰值先压下去, \
                     再让伺服补足响度"
                .to_owned(),
        };
        let message = match kind {
            MISS_KIND_UNMEASURABLE => format!(
                "母带响度无法测量, 因此无法判定目标 {target} LUFS 是否达成: {}",
                self.measurement_note.unwrap_or("(未给出原因)")
            ),
            MISS_KIND_TRUE_PEAK_CEILING_BOUND => {
                let before = self.before_gain_lufs.unwrap_or(f32::NAN);
                let needed = target - before;
                let after = match self.measured_lufs {
                    Some(value) => format!("{value} LUFS"),
                    None => "测不出".to_owned(),
                };
                let delta = self.delta_lu.unwrap_or(f32::NAN);
                let trim = suggested_trim_db.unwrap_or(0.0);
                format!(
                    "母带响度未达标: 真峰值上限 {} dBTP 绑定了增益 —— 施加前实测 {before} LUFS, \
                     达到目标 {target} LUFS 需要 {needed:+} dB, 上限只放行 {gain:+} dB, \
                     施加后复测 {after}, 差 {delta} LU (容差 ±{} LU); \
                     先把真峰值压低至少 {} dB (加 masteringClipper 削波段, 或用限制器) 或降低目标后重试{}",
                    self.true_peak_ceiling_dbtp.unwrap_or(f32::NAN),
                    self.tolerance_lu,
                    -trim,
                    mix_hint,
                )
            }
            _ => match self.measured_lufs {
                Some(after) => {
                    let delta = self.delta_lu.unwrap_or(f32::NAN);
                    format!(
                        "母带响度未达标: 已施加 {gain:+} dB, 复测 {after} LUFS, 目标 {target} LUFS, \
                         差 {delta} LU (容差 ±{} LU); 门限积分对增益非严格线性, \
                         可按差值微调母带电平或目标后重试",
                        self.tolerance_lu
                    )
                }
                None => format!(
                    "母带响度未达标: 已施加 {gain:+} dB 后复测无读数: {}; \
                     施加前实测 {} LUFS, 目标 {target} LUFS —— 目标已贴着绝对门限, \
                     提高目标后重试",
                    self.measurement_note.unwrap_or("(未给出原因)"),
                    self.before_gain_lufs.unwrap_or(f32::NAN),
                ),
            },
        };
        let warning = serde_json::json!({
            "code": "loudnessTargetMissed",
            "message": message,
            "reasonKind": kind,
            "targetLufs": target,
            "achievedIntegratedLufs": json_f32(self.measured_lufs),
        });
        fault_json!(render_failed, message, "reason": "loudnessTargetMissed",
                "reasonKind": kind,
                "outputWritten": false,
                "loudness": self.to_value(),
                "warnings": [warning],
                "measuredIntegratedLufs": json_f32(self.before_gain_lufs),
                "targetLufs": target,
                "appliedGainDb": json_f32(self.applied_gain_db),
                "gainBound": self.gain_bound,
                "achievedIntegratedLufs": json_f32(self.measured_lufs),
                "deltaLu": json_f32(self.delta_lu),
                "toleranceLu": self.tolerance_lu,
                "truePeakCeilingDbtp": json_f32(self.true_peak_ceiling_dbtp),
                "suggestedTrimDb": json_f32(suggested_trim_db),
                "reachableIntegratedLufs": json_f32(self.reachable_lufs),
                "reachability": self.reachability(),
                "measurementNote": self.measurement_note,
                "algorithm": "ITU-R BS.1770-4",)
    }
}

/// `f32` → JSON：非有限值写 `null`（`serde_json` 会把 `Infinity`/`NaN` 静默写成 `null`
#[must_use]
fn json_f32(value: Option<f32>) -> Value {
    match value {
        Some(number) if number.is_finite() => Value::from(number),
        _ => Value::Null,
    }
}

/// 音高（含弯音曲线/滑音终点）超过 Nyquist，以及向上移调带限将内容钳位/近静音时的预警。
/// `extra_findings` 来自 clip 移调与 SFZ 高音触发的可测带限读数，统一合并为
/// `pitchExceedsNyquist`（每条 finding 自带 `surface` / 触发音高或移调量 / 倍率）。
fn pitch_exceeds_nyquist_warning(
    project: &YebanProjectV1,
    sample_rate: u32,
    extra_findings: &[Value],
) -> Option<Value> {
    let nyquist = f64::from(sample_rate) * 0.5;
    if nyquist <= 0.0 || !nyquist.is_finite() {
        return None;
    }
    let mut findings: Vec<Value> = Vec::new();
    for (track_id, track) in &project.tracks {
        if !project.track_is_audible(*track_id) {
            continue;
        }
        for placement in track.clips.values() {
            if !project.placement_is_audible(placement) {
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let Some(notes) = entry.content.notes() else {
                continue;
            };
            for note in notes.values() {
                if note.velocity == 0 || !note.triggers(project.rng_seed) {
                    continue;
                }
                let mut max_semitone = f64::from(note.pitch);
                if let Some(slide) = note.slide.as_ref() {
                    max_semitone = max_semitone.max(f64::from(slide.target_pitch));
                }
                let max_bend_cents = note
                    .pitch_bend_curve
                    .iter()
                    .map(|(_, cents)| f64::from(*cents))
                    .fold(0.0_f64, f64::max);
                max_semitone += max_bend_cents / 100.0;
                let frequency = 440.0 * libm::pow(2.0, (max_semitone - 69.0) / 12.0);
                if frequency > nyquist {
                    findings.push(serde_json::json!({
                        "trackId": track_id.to_canonical_string(),
                        "clipId": placement.clip_id.to_canonical_string(),
                        "noteId": note.id.to_canonical_string(),
                        "pitch": note.pitch,
                        "maxBendCents": max_bend_cents,
                        "frequencyHz": (frequency * 100.0).round() / 100.0,
                    }));
                }
            }
        }
    }
    findings.extend(extra_findings.iter().cloned());
    pitch_bandlimit::nyquist_warning_from_findings(findings, sample_rate)
}

/// 汇总本次渲染真正会命中的向上移调带限读数：
/// - 可闻轨上 `pitch_shift_cents > 0` 的音频片段（源 PCM 已在 `asset_cache` 中裁剪/重采样）；
/// - 已武装 SFZ 轨在既定排程音符上被带限 sinc 钳位/近静音的命中项。
fn render_pitch_bandlimit_findings(
    project: &YebanProjectV1,
    sample_rate: u32,
    asset_cache: &BTreeMap<AssetHash, Option<Arc<PreparedAsset>>>,
    timbre: &EngineTimbre,
) -> Vec<Value> {
    let mut findings = Vec::new();
    for (track_id, track) in &project.tracks {
        if !project.track_is_audible(*track_id) {
            continue;
        }
        for placement in track.clips.values() {
            if !project.placement_is_audible(placement) {
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let ClipContent::Audio {
                asset,
                pitch_shift_cents,
                ..
            } = &entry.content
            else {
                continue;
            };
            let ratio = pitch_bandlimit::pitch_ratio_from_cents(*pitch_shift_cents);
            if *pitch_shift_cents <= 0.0 || ratio <= 1.02 {
                continue;
            }
            let Some(Some(prepared)) = asset_cache.get(asset) else {
                continue;
            };
            let channels = usize::from(prepared.source_channels.max(1));
            let fraction = pitch_bandlimit::attenuated_energy_fraction(
                &prepared.samples,
                channels,
                1.0 / ratio,
            );
            if fraction < pitch_bandlimit::BANDLIMIT_ATTENUATED_ENERGY_THRESHOLD {
                continue;
            }
            findings.push(pitch_bandlimit::clip_finding(
                Some(*track_id),
                placement.clip_id,
                Some(placement.id),
                *pitch_shift_cents,
                ratio,
                fraction,
                f64::from(sample_rate) * 0.5 * f64::from(1.0 / ratio),
                sample_rate,
            ));
        }
        if let Some(summary) = timbre.armed_sfz(*track_id) {
            for finding in &summary.bandlimit_findings {
                findings.push(pitch_bandlimit::sfz_finding(*track_id, finding));
            }
        }
    }
    findings
}

/// ⭐ `#225`：削波 / 真峰值过载时**唯一**的那条预警（`data.warnings[]` 的一个元素，可寻址）。
fn clipping_warning(
    clipped_samples: u64,
    true_peak_dbtp: Option<f32>,
    headroom_db: Option<f32>,
    peak_after: f32,
    reports: &[SourceReport],
) -> Option<Value> {
    let true_peak_over = true_peak_dbtp.is_some_and(|peak| peak > 0.0);
    if clipped_samples == 0 && !true_peak_over {
        return None;
    }
    let true_peak_only = clipped_samples == 0;
    let (basis, basis_db, basis_unit) = match true_peak_dbtp {
        Some(peak) if peak.is_finite() => ("truePeakDbtp", peak, "dBTP"),
        _ => (
            "samplePeakDbfs",
            math::amplitude_dbfs(peak_after).unwrap_or(0.0),
            "dBFS",
        ),
    };
    let suggested_trim_db = math::suggested_trim_db(basis_db);
    let formula = format!("suggestedTrimDb = -(ceil({basis} * 2) / 2)");
    let loudest = reports
        .iter()
        .filter(|report| report.peak > 0.0)
        .max_by(|left, right| {
            left.peak.total_cmp(&right.peak).then_with(|| {
                right
                    .node
                    .to_canonical_string()
                    .cmp(&left.node.to_canonical_string())
            })
        });
    let loudest_value = loudest.map_or(Value::Null, |report| {
        let source_dbfs = math::amplitude_dbfs(report.peak);
        serde_json::json!({
            "node": report.node.to_canonical_string(),
            "track": report.track.clone(),
            "kind": report.kind,
            "peak": report.peak,
            "peakDbfs": json_f32(source_dbfs),
            "suggestedSourceTrimDb": json_f32(source_dbfs.map(math::suggested_trim_db)),
        })
    });
    let loudest_hint = loudest.map_or_else(
        || "本次没有任何源产生非零样本（母带过载来自别处？）".to_owned(),
        |report| {
            let source_dbfs = math::amplitude_dbfs(report.peak);
            let source_dbfs_text = source_dbfs
                .map_or_else(|| "null".to_owned(), |value| format!("{value:.6}"));
            let active_nonzero_sources = reports.iter().filter(|r| r.peak > 0.0).count();
            let summing = source_dbfs.is_none_or(|value| math::suggested_trim_db(value) == 0.0);
            let summing_note = if summing && active_nonzero_sources > 1 {
                "；⚠ 它**自己**没有过满量程 ⇒ 削波来自**多源求和**，⛔ 单独减这一条不会解决，\
                 请按 suggestedTrimDb 减母带（或逐条配平）"
            } else if summing {
                "；⚠ 源节点**渲染前**峰值未过满量程，削波来自**插入效果器链或母带总线增益**，\
                 请检查轨/母带效果器增益或按 suggestedTrimDb 下调母带"
            } else {
                ""
            };
            format!(
                "最响的源是 `{}`（node `{}`, kind `{}`, peakDbfs = {source_dbfs_text}{summing_note}）",
                report.track,
                report.node.to_canonical_string(),
                report.kind
            )
        },
    );
    let headroom_text =
        headroom_db.map_or_else(|| "null".to_owned(), |value| format!("{value:.6}"));
    let hint = if true_peak_only {
        format!(
            "这次导出的母带真峰值过载: clippedSamples = 0（样本本身没有越过 ±1.0，\
             但样本间过冲使 {basis} = {basis_db:.6} {basis_unit}, headroomDb = {headroom_text} dB，\
             大于 0 dBTP）。解码/重采样时可能出现削波。\
             建议把母带增益减 {:.1} dB（{formula}）。\
             {loudest_hint}；想从源上减就改那条轨的 volumeDb \
             (yeban_edit_notes 的 `{{\"kind\":\"setParam\",\"lane\":\"TrackVolume\",\"value\":<新 dB>}}`)。\
             ⚠ 只减最响的一条源 ⛔ 不保证母带因此不削波（其余源仍在求和）；\
             ⛔ 本工具**不自动改增益** —— 这里只是读数 + 建议，音频一个字节都没动。\
             逐源峰值见 data.sources[].peak / .peakDbfs。",
            suggested_trim_db.abs()
        )
    } else {
        format!(
            "这次导出的母带会削波: clippedSamples = {clipped_samples}（这些样本会被 \
             24-bit 量化器钳在 ±1.0）({basis} = {basis_db:.6} {basis_unit}, headroomDb = {headroom_text} dB)。\
             建议把母带增益减 {:.1} dB（{formula}）。\
             {loudest_hint}；想从源上减就改那条轨的 volumeDb \
             (yeban_edit_notes 的 `{{\"kind\":\"setParam\",\"lane\":\"TrackVolume\",\"value\":<新 dB>}}`)。\
             ⚠ 只减最响的一条源 ⛔ 不保证母带因此不削波（其余源仍在求和）；\
             ⛔ 本工具**不自动改增益** —— 这里只是读数 + 建议，音频一个字节都没动。\
             逐源峰值见 data.sources[].peak / .peakDbfs。",
            suggested_trim_db.abs()
        )
    };
    Some(serde_json::json!({
        "code": if true_peak_only { "exportTruePeak" } else { "exportClipping" },
        "severity": "warning",
        "blocking": false,
        "clippedSamples": clipped_samples,
        "truePeakDbtp": json_f32(true_peak_dbtp),
        "headroomDb": json_f32(headroom_db),
        "suggestedTrimDb": suggested_trim_db,
        "suggestedTrimDbFormula": formula,
        "basis": basis,
        "loudestSource": loudest_value,
        "hint": hint,
    }))
}

/// `normalize` 与 `targetLufs` 同给时的明确冲突告警（单一来源，单轮与多轮路径共用）。
/// `normalize` 与 `targetRmsDb` 同给时的明确冲突告警。
fn normalize_ignored_by_target_rms_warning(request: &RenderRequest) -> Option<Value> {
    (request.normalize && request.target_rms_db().is_some()).then(|| {
        serde_json::json!({
            "code": "normalizeIgnoredByTargetRmsDb",
            "message": "normalize=true 的峰值归一化被 targetRmsDb 目标 RMS 级整体覆盖；最终增益以 targetRmsDb 为准",
            "field": "normalize"
        })
    })
}

/// 单声道交付时立体声读数（dcOffsetLeft/Right、stereoCorrelation、monoSum*）
/// 描述的是下混**前**的立体声母带，响亮披露以免误读为单声道文件读数。
fn mono_stereo_metrics_warning(out_channels: usize) -> Option<Value> {
    (out_channels == 1).then(|| {
        serde_json::json!({
            "code": "monoStereoMetricsPreDownmix",
            "severity": "warning",
            "blocking": false,
            "channels": out_channels,
            "hint": "channels=1 单声道交付: dcOffsetLeft/dcOffsetRight/stereoCorrelation/monoSumPeakDb/monoSumRmsDb 为 (L+R)/2 下混前立体声母带读数, 不是单声道文件读数; 交付 RMS 见 data.rms.achievedRmsDbfs (下混后口径)",
        })
    })
}

/// `normalize=true` 落在全静音母带上时的明确告警（ISS-MYACNKIX-3D864F）：
/// 峰值为 0 时任何增益都够不到目标，归一化只能 no-op；与 `targetLufs`
/// 静音时响亮报错同口径，不得以 `warnings: []` 静默假成功。仅当
/// normalize 真正生效（未被 targetLufs / targetRmsDb 覆盖）时才报，
/// 那两条路径的静音未达标已由各自的响亮失败覆盖。
fn normalize_silent_master_warning(request: &RenderRequest, peak_before: f32) -> Option<Value> {
    let normalize_active =
        request.normalize && request.target_lufs().is_none() && request.target_rms_db().is_none();
    (normalize_active && peak_before == 0.0).then(|| {
        serde_json::json!({
            "code": "normalizeSilentMaster",
            "severity": "warning",
            "blocking": false,
            "field": "normalize",
            "peakBefore": peak_before,
            "peakAfter": peak_before,
            "target": NORMALIZE_TARGET,
            "applied": false,
            "message": "normalize=true 未能施加: 母带全静音 (峰值 0), 任何增益都够不到归一化目标, 样本未改动",
            "hint": "检查轨道静音/独奏、母带静音与音源是否出声; 静音导出本身合法, 但 normalize 目标未达成, 不要把本次成功读作已归一化",
        })
    })
}

fn normalize_ignored_by_target_lufs_warning(request: &RenderRequest) -> Option<Value> {
    (request.normalize && request.target_lufs().is_some()).then(|| {
        serde_json::json!({
            "code": "normalizeIgnoredByTargetLufs",
            "message": "normalize=true 的峰值归一化先执行，但其结果随后被 targetLufs 目标响度级整体覆盖；最终增益以 targetLufs 为准",
            "field": "normalize"
        })
    })
}

/// `normalize=true` 与 `autoHeadroomPeakDb` 同给时的明确覆盖告警（单一来源，
/// 单轮与多轮对齐路径共用；多轮每轮 pass_request 会关掉 normalize，必须在
/// 最终回执按原始请求补回该披露，不能随轮次模式消失）。
fn normalize_overrides_headroom_warning(
    request: &RenderRequest,
    project: &YebanProjectV1,
) -> Option<Value> {
    (request.normalize
        && (request.auto_headroom_peak_db().is_some()
            || project.master_auto_headroom_peak_db().is_some()))
    .then(|| {
        serde_json::json!({
            "code": "normalizeOverridesHeadroom",
            "message": "normalize=true superseded autoHeadroomPeakDb for the final master peak",
        })
    })
}

/// **normalize 真峰值不可测预警**（T-FIX-1156）。
fn normalize_true_peak_unverified_warning(
    requested: bool,
    applied: bool,
    true_peak_dbtp: Option<f32>,
    peak_after: f32,
) -> Option<Value> {
    if !requested || !applied || true_peak_dbtp.is_some() {
        return None;
    }
    let sample_peak_dbfs = math::amplitude_dbfs(peak_after);
    let basis_dbfs = sample_peak_dbfs.unwrap_or(0.0);
    let conservative_basis = if basis_dbfs >= NORMALIZE_TRUE_PEAK_CEILING_DBTP {
        basis_dbfs + 0.5
    } else {
        basis_dbfs
    };
    let suggested_trim_db = math::suggested_trim_db(conservative_basis);
    let formula = if basis_dbfs >= NORMALIZE_TRUE_PEAK_CEILING_DBTP {
        "suggestedTrimDb = -(ceil((samplePeakDbfs + 0.5) * 2) / 2)"
    } else {
        "suggestedTrimDb = -(ceil(samplePeakDbfs * 2) / 2)"
    };
    Some(serde_json::json!({
        "code": "normalizeTruePeakUnverified",
        "severity": "warning",
        "blocking": false,
        "clippedSamples": 0,
        "truePeakDbtp": Value::Null,
        "headroomDb": Value::Null,
        "suggestedTrimDb": suggested_trim_db,
        "suggestedTrimDbFormula": formula,
        "basis": "samplePeakDbfs",
        "hint": format!(
            "normalize 已施加增益，但真峰值测不出（samplePeakDbfs = {} dBFS）⇒ \
             0 dBTP 天花板是否达标未被核验。建议保守减 {:.1} dB（{formula}）；\
             ⛔ 本工具不自动改增益，也不把'测不出'写成 0 dBTP。",
            sample_peak_dbfs.map_or_else(|| "null".to_owned(), |value| format!("{value:.6}")),
            suggested_trim_db.abs()
        ),
    }))
}

/// **缺资产音频预警**（`data.warnings[]` 的一条来源）：可闻轨上排了音频片段，
#[must_use]
fn missing_audio_assets_warning(reports: &[SourceReport]) -> Option<Value> {
    let count: usize = reports
        .iter()
        .map(|report| report.missing_audio_assets.len())
        .sum();
    if count == 0 {
        return None;
    }
    let assets: Vec<Value> = reports
        .iter()
        .flat_map(|report| {
            report.missing_audio_assets.iter().map(|missing| {
                serde_json::json!({
                    "hash": missing.hash.clone(),
                    "asset": missing.hash.clone(),
                    "track": missing.track.clone(),
                    "node": missing.node.to_canonical_string(),
                    "clip": missing.clip_id.to_canonical_string(),
                    "clipId": missing.clip_id.to_canonical_string(),
                    "placement": missing.placement_id.to_canonical_string(),
                    "originalPath": missing.original_path.clone(),
                })
            })
        })
        .collect();
    Some(serde_json::json!({
        "code": "missingAudioAssets",
        "severity": "warning",
        "blocking": false,
        "count": count,
        "assets": assets,
        "hint": "本次渲染有音频片段引用的资产只在工程索引里、会话资产池里没有字节；\
                 这些片段在时间线上存在，但没有进入母带（导出文件里对应区间是静音）。\
                 请检查容器 assets/{sha256} 是否存在且字节完整；\
                 ⛔ 本工具不自动修，音频一个字节都没动。",
    }))
}

/// **采样器缺样本预警**（T-FIX-2020567）：任一源的采样器有声明样本根本
/// 不可得（`missingSamplePaths` 非空，含未被当前谱子触发的缺层）时，
/// 顶层 `warnings[]` 逐轨点名。部分缺层时其余区域照常发声、源峰值非零，
/// 静音源预警不会触发 —— 没有这一条就是静默假 ok。复用装载侧既有码
/// `sfzSamplesUnreadable`，不新增警告码。
#[must_use]
fn sampler_missing_samples_warning(reports: &[SourceReport]) -> Option<Value> {
    let tracks: Vec<Value> = reports
        .iter()
        .filter_map(|report| {
            let sampler = report.sampler.as_ref()?;
            if sampler.missing_sample_paths.is_empty() {
                return None;
            }
            Some(serde_json::json!({
                "node": report.node.to_canonical_string(),
                "track": report.track.clone(),
                "missingSamplePaths": sampler.missing_sample_paths,
                "count": sampler.missing_sample_paths.len(),
            }))
        })
        .collect();
    if tracks.is_empty() {
        return None;
    }
    let count: usize = tracks
        .iter()
        .filter_map(|track| track["count"].as_u64())
        .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
        .sum();
    Some(serde_json::json!({
        "code": "sfzSamplesUnreadable",
        "severity": "warning",
        "blocking": false,
        "count": count,
        "tracks": tracks,
        "hint": format!(
            "本次渲染有 {count} 个采样器声明样本根本不可得（逐轨见 tracks[].missingSamplePaths，             含未被当前谱子触发的缺层）：命中这些样本的音符没有文件样本发声，             其余区域照常出声，所以母带不是全静音、但缺层是数字静音。             把样本放到 SFZ sample= 相对路径解析得到的位置后重渲；             ⛔ 本工具不自动修，音频一个字节都没动。"
        ),
    }))
}

/// T-FIX-2020926：采样器 SFZ 解析告警（含缺失 `#include` 被跳过）必须进
/// `warnings[]` 并随 diagnostics 传播，不能在渲染/分轨回执里静默丢失。
#[must_use]
fn sampler_parser_warnings(reports: &[SourceReport]) -> Vec<Value> {
    reports
        .iter()
        .filter_map(|report| {
            let sampler = report.sampler.as_ref()?;
            if sampler.parser_warnings.is_empty() {
                return None;
            }
            Some(serde_json::json!({
                "code": "sfzParserWarning",
                "severity": "warning",
                "blocking": false,
                "node": report.node.to_canonical_string(),
                "track": report.track,
                "path": sampler.path,
                "count": sampler.parser_warnings.len(),
                "parserWarnings": sampler.parser_warnings,
                "display": sampler.parser_warnings.join(" | "),
                "hint": "采样器 SFZ 解析存在降级/跳过项（含缺失 #include 的片段区域）：这些片段不参与本次渲染/分轨，按 parserWarnings 补齐被包含文件后重渲；⛔ 不是完整乐器成功。",
            }))
        })
        .collect()
}

/// **静音源预警**（`data.warnings[]` 的第二条来源）：可闻、排了内容，却一个非零样本都没出。
#[must_use]
fn silent_sources_warning(reports: &[SourceReport], has_render_range: bool) -> Option<Value> {
    let silent: Vec<&SourceReport> = reports
        .iter()
        .filter(|report| {
            report.audible
                && report.peak == 0.0
                && (report.notes > 0
                    || report
                        .audio_clips
                        .saturating_add(report.audio_clips_unrendered)
                        > 0)
        })
        .collect();
    if silent.is_empty() {
        return None;
    }
    let sampler_blocking = silent.iter().any(|report| {
        report.sampler.as_ref().is_some_and(|sampler| {
            sampler.notes > 0
                && sampler.decoded_samples == 0
                && !(sampler.cc_gate_census.gate_silent_regions > 0
                    && sampler.missing_sample_paths.is_empty())
        })
    });
    let cc_gated: Vec<&SourceReport> = silent
        .iter()
        .copied()
        .filter(|report| {
            report.sampler.as_ref().is_some_and(|sampler| {
                sampler.cc_gate_census.gate_silent_regions > 0
                    && sampler.missing_sample_paths.is_empty()
            })
        })
        .collect();
    let cc_gate_regions: usize = cc_gated
        .iter()
        .filter_map(|report| report.sampler.as_ref())
        .map(|sampler| sampler.cc_gate_census.gate_silent_regions)
        .sum();
    let cc_amplitude_regions: usize = cc_gated
        .iter()
        .filter_map(|report| report.sampler.as_ref())
        .map(|sampler| sampler.cc_gate_census.amplitude_silent_regions)
        .sum();
    let cc_silent_regions: usize = cc_gated
        .iter()
        .filter_map(|report| report.sampler.as_ref())
        .map(|sampler| sampler.cc_gate_census.silent_regions)
        .sum();
    let mut cc_numbers: BTreeSet<u8> = BTreeSet::new();
    for report in &cc_gated {
        if let Some(sampler) = report.sampler.as_ref() {
            cc_numbers.extend(sampler.cc_gate_census.cc_numbers.iter().copied());
        }
    }
    let cc_gate_note = if cc_gated.is_empty() {
        String::new()
    } else {
        format!(
            " 其中 {} 条采样器轨的静音来自 **CC 门控**（乐器初值下门控关着 {} 个区域、\
             有效振幅为 0 的 {} 个区域，涉及 CC {:?}）：这些区域要求控制器离开初值\
             （`<control> set_ccN` 种子；工程 `MidiCc` 泳道可覆写）才发声，\
             ⛔ 不是缺样本，也不是装载失败。",
            cc_gated.len(),
            cc_gate_regions,
            cc_amplitude_regions,
            cc_numbers,
        )
    };
    let named: Vec<Value> = silent
        .iter()
        .map(|report| {
            let mut value = serde_json::json!({
                "node": report.node.to_canonical_string(),
                "track": report.track.clone(),
                "kind": report.kind,
                "notes": report.notes,
                "audioClips": report.audio_clips,
                "audioClipsUnrendered": report.audio_clips_unrendered,
                "notesSilenced": report.notes_silenced,
            });
            if let Some(sampler) = report.sampler.as_ref()
                && sampler.cc_gate_census.gate_silent_regions > 0
            {
                value["ccGateCensus"] = sampler.cc_gate_census.to_value();
            }
            value
        })
        .collect();
    let plugin_blocking = silent
        .iter()
        .any(|report| report.kind == "plugin-instrument" && report.notes > 0 && report.peak == 0.0);
    let is_blocking = sampler_blocking || plugin_blocking;
    let plugin_note = if plugin_blocking {
        " 其中含外部插件乐器轨 `notes > 0` 且输出峰值为 0（全静音）：已按**阻断语义**告警（severity=error / blocking=true / pluginBlocking=true）。"
    } else {
        ""
    };
    let sample_note = if sampler_blocking {
        " 其中含采样器轨 `notes > 0` 且 `decodedSamples = 0`：这是样本缺失造成的整轨静音，\
         已按**阻断语义**告警（severity=error / blocking=true / sampleBlocking=true）；\
         装好样本包后重渲即可。"
    } else {
        ""
    };
    let range_note = if has_render_range {
        " 若本次指定了导出时间窗（startTick/endTick/durationSeconds/frames），静音也可能只是因为该源的内容落在窗口之外。"
    } else {
        ""
    };
    let hint = format!(
        "本次渲染里有 {} 条源被判定为**可闻**、也确实排了内容（音符或音频片段），\
         但源节点输出**一个非零样本都没有** —— 它们没有出现在母带里。\
         请逐条检查：轨是否被别的 solo 门控（`audible` 已按 mute/solo 判过）、\
         轨推子/声相是否为 0、路由边是否断开、采样器是否缺样本\
         （`sources[].sampler.missingSamplePaths`）、音频片段引用的资产是否缺字节\
         （另见同批 `missingAudioAssets`）。{range_note}{sample_note}{plugin_note}{cc_gate_note}\
         ⚠ 若这些轨本来就不该出声，请删掉它们的内容，而不是让「渲染成功」掩盖静音。\
         ⛔ 本工具**不自动修**，音频一个字节都没动。",
        silent.len()
    );
    let mut warning = serde_json::json!({
        "code": "silentSources",
        "severity": if is_blocking { "error" } else { "warning" },
        "blocking": is_blocking,
        "sampleBlocking": sampler_blocking,
        "pluginBlocking": plugin_blocking,
        "count": silent.len(),
        "sources": named,
        "hint": hint,
    });
    if !cc_gated.is_empty() {
        warning["ccGateSourceCount"] = serde_json::json!(cc_gated.len());
        warning["ccGateCensus"] = serde_json::json!({
            "silentAtDefaultCc": cc_silent_regions,
            "byGate": cc_gate_regions,
            "byAmplitude": cc_amplitude_regions,
            "ccNumbers": cc_numbers,
        });
    }
    Some(warning)
}

/// ⭐ ADR 4148：**被渲染跳过的侧链边**预警（`data.warnings[]` 的一条来源）。
///
/// 逐条点名边 id、源/目的与跳过原因（`reason` 取 [`SidechainSkipKind::as_str`] 的稳定线名），
/// ⛔ 只报告：不改胜者规则、不改任何音频。去重由渲染计划负责（`(边, 原因)` 一次）。
fn sidechain_skips_warning(skips: &[SidechainSkip]) -> Option<Value> {
    if skips.is_empty() {
        return None;
    }
    let edges: Vec<Value> = skips
        .iter()
        .map(|skip| {
            serde_json::json!({
                "edge": skip.edge.to_canonical_string(),
                "source": skip.source.to_canonical_string(),
                "dest": skip.dest.to_canonical_string(),
                "reason": skip.kind.as_str(),
            })
        })
        .collect();
    Some(serde_json::json!({
        "code": "sidechainEdgeSkipped",
        "severity": "warning",
        "blocking": false,
        "count": skips.len(),
        "edges": edges,
        "hint": "这些侧链边**没有**进入本次渲染：每条都点名了源/目的与跳过原因                 （laneIncomplete / laneCrossTrack / laneNoLayout / laneKeyNotInGroup /                  laneGroupNotArmed / laneGroupAlreadyRouted / destNotArmed / destAlreadyRouted /                  levelOrder / sameLayerCycle / endpointNotRendered）。                 destAlreadyRouted 与 laneGroupAlreadyRouted 是同一条目的/分组已有生效键路由                 （v1 单键：先到者赢）——⛔ 渲染结果没有因为加这条报告而改变；                 要改就让另一条边先声明，或删掉不生效的那条。                 ⛔ 本工具不自动修，母带一个字节都没动。",
    }))
}

/// ⭐ P2-3：**鼓机键位不全**的设备预警（`data.warnings[]` 的一条来源）。
fn incomplete_drum_note_map_warning(
    tracks: &BTreeMap<EntityId, TrackV3>,
    source_nodes: &[EntityId],
) -> Option<Value> {
    let mut devices: Vec<Value> = Vec::new();
    for node in source_nodes {
        let Some(track) = tracks.get(node) else {
            continue;
        };
        for (slot, device) in track.devices.iter().enumerate() {
            if device.bypassed {
                continue;
            }
            if let Some(missing) = yeban_model::drums::incomplete_drum_note_map(device) {
                devices.push(serde_json::json!({
                    "track": track.name,
                    "trackNode": node.to_canonical_string(),
                    "slot": slot,
                    "device": device.name,
                    "deviceId": device.id.to_canonical_string(),
                    "missingNoteNames": missing,
                }));
            }
        }
    }
    if devices.is_empty() {
        return None;
    }
    let count = devices.len();
    let hint = format!(
        "本次渲染里有 {count} 台设备的鼓机键位映射**不完整**：引擎只在五个键位名 \
         （kick_note / snare_note / closed_hat_note / open_hat_note / clap_note）\
         全部写出且取值有限时才识别为鼓机，缺一个 ⇒ 整台设备不被识别、该轨改走 \
         复音合成器 ⇒ 渲染成功但鼓机不出声。请逐条补全 `missingNoteNames` 点名的 \
         键位，或删掉该设备全部 `*_note` 参数（按普通复音合成器用）。\
         ⛔ 本工具**不自动修**，音频一个字节都没动。"
    );
    Some(serde_json::json!({
        "code": "incompleteDrumNoteMap",
        "severity": "warning",
        "blocking": false,
        "count": count,
        "devices": devices,
        "hint": hint,
    }))
}

/// 立体声 DC 偏移 / 相位兼容性实测读数（母带与音频诊断共用同一份公式）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StereoDcMetrics {
    /// 左声道直流偏移（均值，线性幅度）。
    pub dc_left: f64,
    /// 右声道直流偏移（均值，线性幅度）。
    pub dc_right: f64,
    /// 左右声道去均值后的相关系数（`None` = 静音/无法计算）。
    pub correlation: Option<f64>,
    /// 折叠单声道 `(L+R)/2` 的样本峰值（dBFS）。
    pub mono_sum_peak_db: f64,
    /// 折叠单声道 `(L+R)/2` 的 RMS（dBFS）。
    pub mono_sum_rms_db: f64,
}

fn linear_to_db(value: f64) -> f64 {
    if value > 1.0e-12 {
        20.0 * value.log10()
    } else {
        -120.0
    }
}

fn stereo_dc_metrics_pairs(
    frames: usize,
    mut pair: impl FnMut(usize) -> (f32, f32),
) -> StereoDcMetrics {
    if frames == 0 {
        return StereoDcMetrics {
            dc_left: 0.0,
            dc_right: 0.0,
            correlation: None,
            mono_sum_peak_db: -120.0,
            mono_sum_rms_db: -120.0,
        };
    }
    let mut sum_l = 0.0_f64;
    let mut sum_r = 0.0_f64;
    let mut sum_ll = 0.0_f64;
    let mut sum_rr = 0.0_f64;
    let mut sum_lr = 0.0_f64;
    let mut mono_peak = 0.0_f64;
    let mut mono_sq = 0.0_f64;
    for index in 0..frames {
        let (ls, rs) = pair(index);
        let l = f64::from(ls);
        let r = f64::from(rs);
        sum_l += l;
        sum_r += r;
        sum_ll += l * l;
        sum_rr += r * r;
        sum_lr += l * r;
        let mono = 0.5 * (l + r);
        mono_peak = mono_peak.max(mono.abs());
        mono_sq += mono * mono;
    }
    let n = frames as f64;
    let mean_l = sum_l / n;
    let mean_r = sum_r / n;
    let var_l = (sum_ll / n - mean_l * mean_l).max(0.0);
    let var_r = (sum_rr / n - mean_r * mean_r).max(0.0);
    let cov = sum_lr / n - mean_l * mean_r;
    let correlation = (var_l > 1.0e-18 && var_r > 1.0e-18)
        .then(|| (cov / (var_l.sqrt() * var_r.sqrt())).clamp(-1.0, 1.0));
    StereoDcMetrics {
        dc_left: mean_l,
        dc_right: mean_r,
        correlation,
        mono_sum_peak_db: linear_to_db(mono_peak),
        mono_sum_rms_db: linear_to_db((mono_sq / n).sqrt()),
    }
}

/// 由左右声道切片计算 DC/相位兼容性读数。
pub(super) fn stereo_dc_metrics_from_lr(left: &[f32], right: &[f32]) -> StereoDcMetrics {
    stereo_dc_metrics_pairs(left.len().min(right.len()), |index| {
        (left[index], right[index])
    })
}

/// 由交错立体声样本计算 DC/相位兼容性读数。
pub(super) fn stereo_dc_metrics_interleaved(samples: &[f32]) -> StereoDcMetrics {
    let frames = samples.len() / 2;
    stereo_dc_metrics_pairs(frames, |index| (samples[index * 2], samples[index * 2 + 1]))
}

/// DC 偏移 / 立体声相位兼容性预警（非阻断；母带与音频诊断共用）。
pub(super) fn dc_phase_warnings(metrics: &StereoDcMetrics) -> Vec<Value> {
    let mut warnings = Vec::new();
    let dc_abs = metrics.dc_left.abs().max(metrics.dc_right.abs());
    if dc_abs >= 1.0e-3 {
        warnings.push(serde_json::json!({
            "code": "dcOffsetDetected",
            "severity": "warning",
            "blocking": false,
            "dcOffsetLeft": (metrics.dc_left * 1_000_000.0).round() / 1_000_000.0,
            "dcOffsetRight": (metrics.dc_right * 1_000_000.0).round() / 1_000_000.0,
            "dcOffsetDb": ((linear_to_db(dc_abs) * 1000.0).round() / 1000.0),
            "thresholdDb": -60.0,
            "hint": "检测到明显直流偏移（|mean| >= -60 dBFS）：会占用动态余量、在单声道折叠/剪辑时产生偏移；请检查素材直流或加高通/去直流处理。⛔ 本工具不改任何样本。",
        }));
    }
    if let Some(correlation) = metrics.correlation
        && correlation <= -0.2
    {
        warnings.push(serde_json::json!({
            "code": "stereoPhaseCancellation",
            "severity": "warning",
            "blocking": false,
            "correlation": (correlation * 10000.0).round() / 10000.0,
            "monoSumPeakDb": (metrics.mono_sum_peak_db * 1000.0).round() / 1000.0,
            "monoSumRmsDb": (metrics.mono_sum_rms_db * 1000.0).round() / 1000.0,
            "hint": "左右声道相关性为负（<= -0.2），折叠为单声道会部分/全部抵消；请检查反相开关、声像或素材相位。⛔ 本工具不改任何声道。",
        }));
    }
    warnings
}

/// Non-blocking warning when an audible non-master track in `StereoBalance` mode
/// is panned hard left or hard right (`|pan| >= 0.9`), which discards the opposite channel.
fn stereo_balance_hard_pan_warning(
    project: &YebanProjectV1,
    source_nodes: &[EntityId],
) -> Option<Value> {
    let any_solo = project.tracks.values().any(|t| t.solo);
    let tracks: Vec<Value> = source_nodes
        .iter()
        .filter(|id| **id != project.master_bus_track_id)
        .filter_map(|id| {
            let track = project.tracks.get(id)?;
            let audible = !track.mute && (!any_solo || track.solo || track.solo_safe);
            if audible
                && matches!(track.pan_mode, yeban_model::PanMode::StereoBalance)
                && track.pan.is_finite()
                && track.pan.abs() >= 0.9
            {
                Some(serde_json::json!({
                    "trackId": track.id.to_canonical_string(),
                    "name": track.name,
                    "pan": track.pan,
                }))
            } else {
                None
            }
        })
        .collect();
    if tracks.is_empty() {
        return None;
    }
    Some(serde_json::json!({
        "code": "stereoBalanceHardPan",
        "severity": "warning",
        "blocking": false,
        "tracks": tracks,
        "hint": "One or more audible tracks use StereoBalance with |pan| >= 0.9, which attenuates the opposite channel. Switch pan_mode to TruePan to fold stereo content instead.",
    }))
}

/// Emit a loud warning when one or more non-bypassed insert devices have no
/// offline DSP implementation (e.g. unrecognized params or Denoise Gate without
/// `gate_*` parameters).
fn device_chain_dsp_skipped_warning(
    project: &YebanProjectV1,
    counts: &BTreeMap<&'static str, u64>,
) -> Option<Value> {
    let skipped_tracks = counts.get("deviceChainDsp").copied().unwrap_or(0);
    if skipped_tracks == 0 {
        return None;
    }
    let mut sample_devices: Vec<Value> = Vec::new();
    for track in project.tracks.values() {
        for device_name in yeban_render::inserts::track_unhandled_dsp_device_names(track) {
            sample_devices.push(serde_json::json!({
                "trackId": track.id.to_canonical_string(),
                "trackName": track.name,
                "deviceName": device_name,
            }));
            if sample_devices.len() >= 8 {
                break;
            }
        }
        if sample_devices.len() >= 8 {
            break;
        }
    }
    Some(serde_json::json!({
        "code": "deviceChainDspSkipped",
        "severity": "warning",
        "blocking": false,
        "skippedTrackCount": skipped_tracks,
        "sampleDevices": sample_devices,
        "message": format!(
            "offline render skipped unhandled device-chain DSP on {skipped_tracks} track(s); verify device parameter names (e.g. gate_* for Noise Gate)"
        ),
    }))
}

/// 未在离线渲染执行的外部插件预警（与冻结路径同一披露口径）。
fn plugins_not_executed_warning(labels: &[String]) -> Option<Value> {
    if labels.is_empty() {
        return None;
    }
    Some(serde_json::json!({
        "code": "pluginsNotExecuted",
        "severity": "warning",
        "blocking": false,
        "count": labels.len(),
        "pluginsNotExecuted": labels,
        "hint": "这些外部插件没有在离线渲染中执行（未绑定/仅首台执行/总线外挂未宿主等）；                 未执行设备的 latencySamples 已从离线 PDC 排除，避免无声器件制造相位错位。                 需要插件声音请改用已宿主插件或内置设备；⛔ 本工具不自动改写工程。",
    }))
}

/// 当前工程里生效的 solo 状态（轨 solo + 摆放 solo）。
pub(crate) fn solo_state_lists(project: &YebanProjectV1) -> (Vec<String>, Vec<String>) {
    let mut solo_tracks = Vec::new();
    let mut solo_clips = Vec::new();
    for (id, track) in &project.tracks {
        if *id == project.master_bus_track_id {
            continue;
        }
        if track.solo {
            solo_tracks.push(id.to_canonical_string());
        }
        for (placement_id, placement) in &track.clips {
            if placement.solo {
                solo_clips.push(placement_id.to_canonical_string());
            }
        }
    }
    (solo_tracks, solo_clips)
}

/// ⭐ T-FIX-2020340：显式请求时长（`durationSeconds` / `frames`，同一代码路径）
/// 远超工程内容终点时的静音尾预警阈值——**唯一定义**，两条请求腿共用。
///
/// 判据（两者同时成立才报）：静音尾 > 5 秒 **且** > 内容时长的 25%。
/// - 5 秒覆盖长混响/延迟尾的正常留白，不误报；
/// - 25% 比例腿防止长工程（如 60 秒内容 + 6 秒尾）被绝对值误报；
/// - 反之短工程请求数倍时长（如 15 秒内容请求 60 秒，静音尾 45 秒）必报。
///
/// 导出时长语义不变：仍按请求长度渲染，只在 `warnings` 里点名。
const SILENT_TAIL_WARNING_MIN_SECONDS: f64 = 5.0;
const SILENT_TAIL_WARNING_MIN_CONTENT_RATIO: f64 = 0.25;

/// 显式时长远超内容终点、末尾补出长静音尾时的非阻断预警。
/// 工程级 `exportEnd` / 自动尾长是工程作者的显式配置，不在此列；
/// 部分渲染区间（`startTick`/`endTick`）由调用方在拼装处排除。
fn silent_tail_padding_warning(
    requested_frames: u64,
    content_end_frames: u64,
    sample_rate: u32,
    duration_source: &str,
) -> Option<Value> {
    if !matches!(
        duration_source,
        "request.durationSeconds" | "request.frames"
    ) || sample_rate == 0
    {
        return None;
    }
    let silent_tail_frames = requested_frames.checked_sub(content_end_frames)?;
    let rate = f64::from(sample_rate);
    let silent_tail_seconds = silent_tail_frames as f64 / rate;
    let content_seconds = content_end_frames as f64 / rate;
    if silent_tail_seconds <= SILENT_TAIL_WARNING_MIN_SECONDS
        || silent_tail_seconds <= content_seconds * SILENT_TAIL_WARNING_MIN_CONTENT_RATIO
    {
        return None;
    }
    let round6 = |seconds: f64| (seconds * 1_000_000.0).round() / 1_000_000.0;
    Some(serde_json::json!({
        "code": "silentTailPadding",
        "severity": "warning",
        "blocking": false,
        "durationSource": duration_source,
        "requestedDurationSeconds": round6(requested_frames as f64 / rate),
        "contentEndsAtSeconds": round6(content_seconds),
        "silentTailSeconds": round6(silent_tail_seconds),
        "hint": format!(
            "请求的导出时长 {:.3} 秒远超工程内容终点 {:.3} 秒，末尾补了 {:.3} 秒静音。\
             导出长度未改（仍按请求渲染）；若这不是有意留白，请把 durationSeconds/frames \
             改到接近 contentEndsAtSeconds（混响尾通常只需再多留几秒）。",
            requested_frames as f64 / rate,
            content_seconds,
            silent_tail_seconds,
        ),
    }))
}

/// solo 状态生效时的非阻断提示（避免试听残留 solo 静默污染导出）。
pub(crate) fn solo_state_warning(project: &YebanProjectV1) -> Option<Value> {
    let (solo_tracks, solo_clips) = solo_state_lists(project);
    if solo_tracks.is_empty() && solo_clips.is_empty() {
        return None;
    }
    Some(serde_json::json!({
        "code": "soloStateActive",
        "severity": "warning",
        "blocking": false,
        "soloTrackIds": solo_tracks,
        "soloClipIds": solo_clips,
        "hint": "本次渲染/导出时工程里存在 solo 状态：非独奏轨/摆放不会进入母带。若这是试听时留下的 solo，请先关闭再重新导出；⛔ 本工具不自动改工程状态。",
    }))
}

/// ⭐ **鼓机未触发音符**预警：鼓机只响应键位映射里的音高，其余音符静默不出声。
fn drum_untriggered_notes_warning(
    project: &YebanProjectV1,
    source_nodes: &[EntityId],
) -> Option<Value> {
    let mut tracks: Vec<Value> = Vec::new();
    for node in source_nodes {
        let Some(track) = project.tracks.get(node) else {
            continue;
        };
        if !project.track_is_audible(*node) {
            continue;
        }
        let mut mapped: Option<BTreeSet<u8>> = None;
        for device in &track.devices {
            if device.bypassed || device.kind != DeviceKind::InternalInstrument {
                continue;
            }
            let mut core: [Option<u8>; yeban_model::drums::NOTE_SLOTS] =
                [None; yeban_model::drums::NOTE_SLOTS];
            let mut extras: [Option<u8>; yeban_model::drums::EXTRA_NOTE_SLOTS] =
                [None; yeban_model::drums::EXTRA_NOTE_SLOTS];
            let mut seen_note_param = false;
            for param in &device.params {
                let name = param.name.to_ascii_lowercase();
                if let Some(index) = yeban_model::drums::note_slot(&name) {
                    seen_note_param = true;
                    core[index] = yeban_model::drums::note_from_f32(param.value);
                } else if let Some(index) = yeban_model::drums::extra_note_slot(&name) {
                    seen_note_param = true;
                    extras[index] = yeban_model::drums::note_from_f32(param.value);
                }
            }
            if !seen_note_param || core.iter().any(Option::is_none) {
                continue;
            }
            let mut notes = BTreeSet::new();
            for note in core.into_iter().flatten() {
                notes.insert(note);
            }
            for note in extras.into_iter().flatten() {
                notes.insert(note);
            }
            mapped = Some(notes);
            break;
        }
        let Some(mapped) = mapped else {
            continue;
        };
        let mut total = 0usize;
        let mut pitches = BTreeSet::new();
        for placement in track.clips.values() {
            if !project.placement_is_audible(placement) {
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let ClipContent::Midi { notes } = &entry.content else {
                continue;
            };
            for note in notes.values() {
                if !mapped.contains(&note.pitch) {
                    total += 1;
                    pitches.insert(note.pitch);
                }
            }
        }
        if total == 0 {
            continue;
        }
        tracks.push(serde_json::json!({
            "track": track.name,
            "trackNode": node.to_canonical_string(),
            "untriggeredNotes": total,
            "unmappedPitches": pitches.into_iter().map(i64::from).collect::<Vec<_>>(),
            "mappedPitches": mapped.into_iter().map(i64::from).collect::<Vec<_>>(),
        }));
    }
    if tracks.is_empty() {
        return None;
    }
    let count = tracks.len();
    Some(serde_json::json!({
        "code": "drumNotesUnmapped",
        "severity": "warning",
        "blocking": false,
        "count": count,
        "tracks": tracks,
        "hint": "这些轨装了鼓机音源，但片段里有音符音高不在该鼓机的 key_*_note 键位映射里，                 因此不会触发任何鼓件、渲染/试听为静音是预期行为。请把音符移到 mappedPitches 里的                 音高，或移除鼓机设备改回复音合成器。⛔ 本工具不自动改任何音符或设备。",
    }))
}

/// ⭐ **未入路由图音轨**预警（`data.warnings[]` 的一条来源）：排了内容、却不在
fn unrouted_tracks_warning(project: &YebanProjectV1, probe_nodes: &[EntityId]) -> Option<Value> {
    let routed: BTreeSet<EntityId> = probe_nodes.iter().copied().collect();
    let orphans: Vec<(&EntityId, &TrackV3)> = project
        .tracks
        .iter()
        .filter(|(track_id, track)| {
            **track_id != project.master_bus_track_id
                && project.track_is_audible(**track_id)
                && (track.sampler.is_some()
                    || track
                        .clips
                        .values()
                        .any(|placement| project.placement_is_audible(placement)))
                && !routed.contains(track_id)
        })
        .collect();
    if orphans.is_empty() {
        return None;
    }
    let track_ids: Vec<Value> = orphans
        .iter()
        .map(|(track_id, _track)| Value::from(track_id.to_canonical_string()))
        .collect();
    let named: Vec<Value> = orphans
        .iter()
        .map(|(track_id, track)| {
            serde_json::json!({
                "trackId": track_id.to_canonical_string(),
                "name": track.name,
            })
        })
        .collect();
    let count = orphans.len();
    let hint = format!(
        "本次渲染里有 {count} 条音轨排了内容（片段或采样器绑定），但不在渲染计划的 \
         路由子图里 —— 它们**没有出现在母带里**，渲染也不会为它们报错。修法：逐条用 \
         `yeban_edit_notes` 的 `addRoutingNode` 把该轨加进 `routing_graph.nodes`，\
         再用 `connectRouting` 建一条到主总线的边（普通音轨 `edgeKind` 用 \
         `TrackToBus`，`AuxReturn` 用 `BusToMaster`）；或删掉这些轨的内容。\
         ⚠ 经 `addTrack` 新建的轨已自动接线，本告警针对的是未入图的存量轨。\
         ⛔ 本工具**不自动修**，音频一个字节都没动。"
    );
    Some(serde_json::json!({
        "code": "unroutedTracks",
        "severity": "warning",
        "blocking": false,
        "count": count,
        "trackIds": track_ids,
        "tracks": named,
        "hint": hint,
    }))
}

/// ⭐ 第五份报告 A-4：主总线推子被推过 0 dB 时的预警
fn master_fader_warning(project: &YebanProjectV1) -> Option<Value> {
    let master = project.tracks.get(&project.master_bus_track_id)?;
    let fader_db = master.volume_db;
    if fader_db.is_nan() || fader_db <= 0.0 {
        return None;
    }
    let hint = format!(
        "主总线推子被推到 +{fader_db:.2} dB。母带链的顺序是推子在前、限幅器在后\
         （限幅器是母带链最后一环）：推子抬高的信号先送进限幅器，成品峰值仍被\
         限幅器天花板钉住，⛔ 不会再把限幅后的输出整体抬过 0 dBFS。代价在限幅器\
         一侧：它要把多出的约 {fader_db:.2} dB 压回去，瞬态更平、可能有泵感。\
         想要更响而不是更平：把推子回到 ≤ 0 dB，改用响度目标（`targetLufs`）达成。\
         ⛔ 本工具不自动改推子，音频一个字节都没动。"
    );
    Some(serde_json::json!({
        "code": "masterFaderAboveUnity",
        "severity": "warning",
        "blocking": false,
        "trackId": master.id.to_canonical_string(),
        "faderDb": json_f32(Some(fader_db)),
        "hint": hint,
    }))
}
/// 设备是否真的消费外部侧链键（用于 sidechainMissingKeyConsumer 告警）。
/// 明确被关闭的压缩器（`compressor_enabled` <= 0.5）不再算消费者：其阈值/比
/// 值参数仍在设备参数表里，但运行态不会读键信号。
pub(crate) fn device_has_enabled_key_consumer(device: &yeban_model::DeviceDefinition) -> bool {
    if device.bypassed {
        return false;
    }
    let mut compressor_flag: Option<bool> = None;
    let mut threshold_only = false;
    let mut other_consumer = false;
    for param in &device.params {
        let name = param.name.to_ascii_lowercase();
        if name == "compressor_enabled" {
            compressor_flag = Some(param.value >= 0.5);
        } else if name == "threshold_db" {
            threshold_only = true;
        } else if name.starts_with("mb_")
            || name.starts_with("gate_")
            || name.starts_with("deq_")
            || name.starts_with("dyn_eq_")
        {
            other_consumer = true;
        }
    }
    match compressor_flag {
        Some(true) => true,
        Some(false) => other_consumer,
        None => other_consumer || threshold_only,
    }
}

/// 侧链边指向的目标轨若没有启用的 key 消费器件（压缩/门限/多段压/动态 EQ），
/// 这条侧链不会改变声音：逐边响亮告警（ISS-MXWJ1249-58B720）。
/// 渲染回执与 connectRouting 编辑回执共用这一条判定，避免两处口径漂移。
pub(super) fn sidechain_missing_consumer_warning(
    project: &YebanProjectV1,
    edge: &yeban_model::RoutingEdge,
) -> Option<Value> {
    if edge.kind != yeban_model::project::RoutingKind::Sidechain {
        return None;
    }
    let dest = project.tracks.get(&edge.destination_node)?;
    let has_consumer = dest.devices.iter().any(device_has_enabled_key_consumer);
    if has_consumer {
        return None;
    }
    Some(serde_json::json!({
        "code": "sidechainMissingKeyConsumer",
        "edgeId": edge.id.to_canonical_string(),
        "edgeKind": "Sidechain",
        "sourceNode": edge.source_node.to_canonical_string(),
        "destinationNode": edge.destination_node.to_canonical_string(),
        "destinationName": dest.name,
        "destinationTrackId": edge.destination_node.to_canonical_string(),
        "gainDb": edge.gain_db,
        "consumerConnected": false,
        "hint": format!(
            "侧链边 {}（{} → {}）的目标轨 [{}] 没有启用的 key 消费器件（压缩/门限/多段压/动态 EQ）；DeEsser / Limiter / VocalRider 不消费外部 key，这条侧链不会改变声音",
            edge.id.to_canonical_string(),
            edge.source_node.to_canonical_string(),
            edge.destination_node.to_canonical_string(),
            dest.name,
        ),
    }))
}

fn sidechain_missing_consumer_warnings(project: &YebanProjectV1) -> Vec<Value> {
    project
        .routing_graph
        .edges
        .values()
        .filter_map(|edge| sidechain_missing_consumer_warning(project, edge))
        .collect()
}

/// 静音的 sidechain key 轨预警（T-FIX-2020449）：key 抽头在插入链之后、
/// 输出级之前，但静音门烘焙在源头（音频片段按可闻性门控、MIDI 排程增益
/// 静音时为 0），所以静音 key 轨的自身内容不再驱动闪避。逐条被静音的
/// key 轨点名它喂的 sidechain 边数与目的轨，编辑回执与渲染回执共用。
/// `only` 给定时只报这些轨（编辑回执只报本次被静音或被接为 key 的轨，
/// 不重复刷既有静音 key）；渲染时传 `None` 报全部。lane 边（源与目的
/// 同轨）不计：整轨静音时该轨本就无声，不是闪避被单独停掉。
pub(super) fn muted_sidechain_key_warnings(
    project: &YebanProjectV1,
    only: Option<&BTreeSet<EntityId>>,
) -> Vec<Value> {
    let mut by_source: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
    for edge in project.routing_graph.edges.values() {
        if edge.kind != RoutingKind::Sidechain
            || edge.source_node == edge.destination_node
            || only.is_some_and(|set| !set.contains(&edge.source_node))
        {
            continue;
        }
        let Some(source) = project.tracks.get(&edge.source_node) else {
            continue;
        };
        if source.mute {
            by_source
                .entry(edge.source_node)
                .or_default()
                .push(edge.destination_node);
        }
    }
    by_source
        .into_iter()
        .map(|(source_id, destinations)| {
            let source_name = project
                .tracks
                .get(&source_id)
                .map_or("", |track| track.name.as_str());
            let destination_names: Vec<Value> = destinations
                .iter()
                .map(|dest| {
                    let name = project
                        .tracks
                        .get(dest)
                        .map_or("", |track| track.name.as_str());
                    serde_json::json!({
                        "trackId": dest.to_canonical_string(),
                        "name": name,
                    })
                })
                .collect();
            serde_json::json!({
                "code": "mutedSidechainKey",
                "severity": "warning",
                "blocking": false,
                "trackId": source_id.to_canonical_string(),
                "track": source_name,
                "sidechainCount": destinations.len(),
                "destinations": destination_names,
                "hint": format!(
                    "轨 [{source_name}] 是 {} 条 sidechain 的 key 且已被静音：静音门在源头，\
                     该轨自身内容不再驱动闪避（ducking 会停），渲染不会报错。\
                     要只听闪避不要静音 key 轨——把 key 轨到主总线的边增益拉低，\
                     或解除静音；⛔ 本工具不自动改工程状态。",
                    destinations.len()
                ),
            })
        })
        .collect()
}

/// 自动化未落地预警：有可求值点但离线渲染器不消费的泳道，必须进 warnings。
fn automation_unsupported_warning(report: &AutomationReport) -> Option<Value> {
    if report.unsupported == 0 {
        return None;
    }
    Some(serde_json::json!({
        "code": "automationLanesNotApplied",
        "severity": "warning",
        "blocking": false,
        "count": report.unsupported,
        "hint": "有自动化泳道未被本次渲染消费（见 data.automation.tracks[].lanes[].supported=false；缺省 summary 会保留这些未成功应用的 lanes，完整逐轨可传 automationDetail:\"full\"）；改目标参数或删掉该泳道后再渲染",
    }))
}

/// 主总线静音预警：渲染输出为纯静音时必须响亮说明原因。
fn master_mute_warning(project: &YebanProjectV1) -> Option<Value> {
    let master = project.tracks.get(&project.master_bus_track_id)?;
    if !master.mute {
        return None;
    }
    Some(serde_json::json!({
        "code": "masterBusMuted",
        "severity": "warning",
        "blocking": false,
        "trackId": master.id.to_canonical_string(),
        "hint": "主总线被静音（master.mute = true）：本次渲染输出是纯静音；请用 setTrackMute 把主总线解除静音后重试",
    }))
}

/// **空工程预警**（T-FIX-2020891）：没有任何片段摆放时，导出产物必然是
/// 纯静音/空文件；与 `export_midi` 的 `noMidiContent` 响亮拒绝同口径，
/// 成功回执必须明示 0 内容与静音由来，不得 `warnings: []` 静默落盘。
/// 渲染、分轨之外的空导出（MusicXML）共用这一处定义。
pub(crate) fn empty_project_warning(project: &YebanProjectV1) -> Option<Value> {
    let placements: usize = project.tracks.values().map(|track| track.clips.len()).sum();
    if placements > 0 {
        return None;
    }
    Some(serde_json::json!({
        "code": "emptyProject",
        "severity": "warning",
        "blocking": false,
        "tracks": project.tracks.len(),
        "clips": project.clip_pool.len(),
        "placements": placements,
        "assets": project.assets.len(),
        "hint": "工程里没有任何片段摆放（0 内容）：本次产物为空/纯静音，不是完整交付。先添加轨道并写入 MIDI 音符或音频片段摆放，再重新导出；可用 yeban_query_project 核对 tracks 与 clip_pool。",
    }))
}

/// 主总线独奏预警：主总线不是音源，独奏不改变源轨可闻性（不是静默 no-op 收据）。
fn master_solo_warning(project: &YebanProjectV1) -> Option<Value> {
    let master = project.tracks.get(&project.master_bus_track_id)?;
    if !master.solo {
        return None;
    }
    Some(serde_json::json!({
        "code": "masterBusSoloIgnored",
        "severity": "warning",
        "blocking": false,
        "trackId": master.id.to_canonical_string(),
        "hint": "主总线是汇合节点，没有可独奏的音源：master.solo 不参与源轨可闻性计算，请改对具体音轨独奏或解除主总线独奏",
    }))
}

/// 区间合法性的唯一实现（顶层单输出与 `outputs[]` 逐项共用）。
fn validate_tick_range(
    start_tick: Option<u64>,
    end_tick: Option<u64>,
    output_index: Option<usize>,
    locale: Locale,
) -> Result<(), Fault> {
    if let (Some(start), Some(end)) = (start_tick, end_tick)
        && start >= end
    {
        let mut data = serde_json::json!({
            "field": "startTick",
            "reason": "invalidRenderRange",
            "startTick": start,
            "endTick": end,
        });
        if let Some(index) = output_index {
            data["field"] = Value::from(format!("outputs[{index}].startTick"));
            data["index"] = Value::from(index);
            data["reason"] = Value::from("renderOutputsInvalidRange");
            data["maxOutputs"] = Value::from(MAX_RENDER_OUTPUTS);
        }
        let start_text = start.to_string();
        let end_text = end.to_string();
        return Err(Fault::invalid_param(
            locale.render(Msg::RangeStartLessEnd, &[&start_text, &end_text]),
            data,
        ));
    }
    Ok(())
}

/// `tailSeconds` 非零只能用于全程渲染；顶层与 `outputs[]` 逐项共用。
fn validate_tail_vs_range(
    tail_seconds_bits: Option<u64>,
    start_tick: Option<u64>,
    end_tick: Option<u64>,
    output_index: Option<usize>,
) -> Result<(), Fault> {
    let Some(bits) = tail_seconds_bits else {
        return Ok(());
    };
    let tail = f64::from_bits(bits);
    if tail <= 0.0 || (start_tick.is_none() && end_tick.is_none()) {
        return Ok(());
    }
    let mut data = serde_json::json!({
        "field": "tailSeconds",
        "tailSeconds": tail,
        "startTick": start_tick,
        "endTick": end_tick,
        "hint": "要保留尾巴请把 endTick 后移到目标终点后再单独导出；非零 tailSeconds 只能用于无 startTick/endTick 的全程渲染",
    });
    if let Some(index) = output_index {
        data["index"] = Value::from(index);
        data["reason"] = Value::from("renderOutputsRangeTailConflict");
        data["maxOutputs"] = Value::from(MAX_RENDER_OUTPUTS);
    }
    Err(Fault::invalid_param(
        format!(
            "`tailSeconds` = {tail} 与 `startTick` / `endTick` 不能同时给: 部分渲染区间的终点已由 `endTick` 精确限定, 不能静默越过 endTick 追加尾巴"
        ),
        data,
    ))
}

fn parse_tick_labeled(value: Option<&Value>, label: &str) -> Result<Option<u64>, Fault> {
    match value {
        None => Ok(None),
        Some(Value::Number(number)) => number.as_u64().map(Some).ok_or_else(|| {
            Fault::invalid_param(
                format!("`{label}` 必须是 ≥ 0 的整数 tick, 实际收到 {number}"),
                serde_json::json!({
                    "field": label,
                    "reason": "invalidRangeTick",
                    "received": number,
                }),
            )
        }),
        Some(other) => Err(Fault::invalid_param(
            format!("`{label}` 必须是 ≥ 0 的整数 tick, 实际收到 {other}"),
            serde_json::json!({
                "field": label,
                "reason": "invalidRangeTick",
                "received": other,
            }),
        )),
    }
}

/// # Errors
fn parse_tick_argument(
    arguments: &Map<String, Value>,
    name: &'static str,
) -> Result<Option<u64>, Fault> {
    parse_tick_labeled(arguments.get(name), name)
}

fn parse_output_item_path(value: Option<&Value>, index: usize) -> Result<PathBuf, Fault> {
    let field = format!("outputs[{index}].path");
    let Some(value) = value else {
        return Err(Fault::invalid_param(
            format!("缺少 `{field}`：`outputs[{index}]` 必须给非空输出路径"),
            serde_json::json!({
                "field": field,
                "index": index,
                "reason": "renderOutputsMissingPath",
                "maxOutputs": MAX_RENDER_OUTPUTS,
            }),
        ));
    };
    let Value::String(text) = value else {
        return Err(Fault::invalid_param(
            format!("`{field}` 必须是非空字符串, 实际收到 {value}"),
            serde_json::json!({
                "field": field,
                "index": index,
                "reason": "renderOutputsInvalidPath",
                "maxOutputs": MAX_RENDER_OUTPUTS,
            }),
        ));
    };
    if text.trim().is_empty() {
        return Err(Fault::invalid_param(
            format!("`{field}` 必须是非空字符串, 实际收到 {value}"),
            serde_json::json!({
                "field": field,
                "index": index,
                "reason": "renderOutputsInvalidPath",
                "maxOutputs": MAX_RENDER_OUTPUTS,
            }),
        ));
    }
    let chars = text.chars().count();
    if chars > MAX_OUTPUT_PATH_CHARS {
        return Err(Fault::invalid_param(
            format!("`{field}` 过长：{chars} 个 Unicode 码点，超过上限 {MAX_OUTPUT_PATH_CHARS}"),
            serde_json::json!({
                "field": field,
                "index": index,
                "reason": "renderOutputsPathTooLong",
                "pathChars": chars,
                "maxPathChars": MAX_OUTPUT_PATH_CHARS,
                "maxOutputs": MAX_RENDER_OUTPUTS,
            }),
        ));
    }
    store::expand_tilde_path(Path::new(text))
}

/// 解析 `yeban_render_master.outputs[]`。缺席 ⇒ `None`（旧单输出路径逐位不变）；
/// 出现即严格校验：非空数组、有界条数、每项仅 `path`/`startTick`/`endTick`、
/// tick 与顶层同规则、禁止重复目标（含相对路径/符号链接指向同一目标）。
pub fn parse_outputs(
    arguments: &Map<String, Value>,
) -> Result<Option<Vec<RenderOutputSpec>>, Fault> {
    parse_outputs_with_locale(arguments, Locale::ZhCn)
}

/// 本地化版本：输出项区间错误按会话语言渲染。
pub fn parse_outputs_with_locale(
    arguments: &Map<String, Value>,
    locale: Locale,
) -> Result<Option<Vec<RenderOutputSpec>>, Fault> {
    let Some(value) = arguments.get("outputs") else {
        return Ok(None);
    };
    let Value::Array(items) = value else {
        return Err(Fault::invalid_param(
            format!("`outputs` 必须是对象数组, 实际收到 {value}"),
            serde_json::json!({
                "field": "outputs",
                "reason": "renderOutputsMustBeArray",
                "maxOutputs": MAX_RENDER_OUTPUTS,
                "hint": "每项形如 {\"path\": \"<输出文件>\", \"startTick\": <整数≥0, 可选>, \"endTick\": <整数≥0, 可选>}",
            }),
        ));
    };
    if items.is_empty() {
        return Err(Fault::invalid_param(
            "`outputs` 不能是空数组：至少给 1 项（上限 64 项）",
            serde_json::json!({
                "field": "outputs",
                "reason": "renderOutputsEmpty",
                "minOutputs": 1,
                "maxOutputs": MAX_RENDER_OUTPUTS,
                "hint": "给至少 1 项 `{path, startTick?, endTick?}`；不批量导出时不要传 `outputs`",
            }),
        ));
    }
    if items.len() > MAX_RENDER_OUTPUTS {
        return Err(Fault::invalid_param(
            format!(
                "`outputs` 数量 {} 超过上限 {MAX_RENDER_OUTPUTS}（同步逐项排队渲染必须有界，避免无界长任务）",
                items.len()
            ),
            serde_json::json!({
                "field": "outputs",
                "reason": "renderOutputsLimitExceeded",
                "requestedOutputs": items.len(),
                "maxOutputs": MAX_RENDER_OUTPUTS,
                "hint": format!("拆成多次调用，每次最多 {MAX_RENDER_OUTPUTS} 项"),
            }),
        ));
    }
    let mut specs: Vec<RenderOutputSpec> = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Value::Object(map) = item else {
            return Err(Fault::invalid_param(
                format!("`outputs[{index}]` 必须是对象, 实际收到 {item}"),
                serde_json::json!({
                    "field": format!("outputs[{index}]"),
                    "index": index,
                    "reason": "renderOutputItemMustBeObject",
                    "maxOutputs": MAX_RENDER_OUTPUTS,
                }),
            ));
        };
        if let Some(field) = map
            .keys()
            .find(|key| !matches!(key.as_str(), "path" | "startTick" | "endTick"))
        {
            let mut data = serde_json::json!({
                "field": field,
                "index": index,
                "reason": "renderOutputsUnknownField",
                "allowedFields": ["path", "startTick", "endTick"],
                "maxOutputs": MAX_RENDER_OUTPUTS,
            });
            if field == "outputs" {
                data["hint"] =
                    Value::from("不支持嵌套 `outputs`；批量项只接受 path/startTick/endTick");
            }
            return Err(Fault::invalid_param(
                format!(
                    "`outputs[{index}]` 含未知字段 `{field}`；只允许 path / startTick / endTick"
                ),
                data,
            ));
        }
        let path = parse_output_item_path(map.get("path"), index)?;
        let start_tick =
            parse_tick_labeled(map.get("startTick"), &format!("outputs[{index}].startTick"))?;
        let end_tick =
            parse_tick_labeled(map.get("endTick"), &format!("outputs[{index}].endTick"))?;
        validate_tick_range(start_tick, end_tick, Some(index), locale)?;
        specs.push(RenderOutputSpec {
            path,
            start_tick,
            end_tick,
        });
    }
    for duplicate_index in 1..specs.len() {
        for first_index in 0..duplicate_index {
            let duplicate = &specs[duplicate_index].path;
            let first = &specs[first_index].path;
            if duplicate == first || store::paths_refer_to_same_target(duplicate, first) {
                return Err(Fault::invalid_param(
                    format!(
                        "`outputs[{duplicate_index}].path` 与 `outputs[{first_index}].path` 指向同一目标 {}，拒绝重复 path（会互相覆盖）",
                        duplicate.display()
                    ),
                    serde_json::json!({
                        "field": "outputs",
                        "reason": "renderOutputsDuplicatePath",
                        "firstIndex": first_index,
                        "duplicateIndex": duplicate_index,
                        "duplicatePath": duplicate.display().to_string(),
                        "maxOutputs": MAX_RENDER_OUTPUTS,
                        "hint": "每个 output 给互不相同的目标文件路径",
                    }),
                ));
            }
        }
    }
    Ok(Some(specs))
}

/// 校验渲染参数。
fn parse_adm_metadata(value: Option<&Value>, format: &str) -> Result<AdmMetadata, Fault> {
    let fields = match value {
        None | Some(Value::Null) => return Ok(AdmMetadata::empty()),
        Some(Value::Object(fields)) => fields,
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`adm` 必须是对象, 实际收到 {other}"
            )));
        }
    };
    if format != "bw64" {
        return Err(
            fault_json!(invalid_param, "ADM 元数据块（axml/bxml/sxml/chna）只能写入 BW64 容器", "field": "adm",
                "reason": "admRequiresBw64",
                "receivedFormat": format,
                "expected": "bw64",),
        );
    }
    let mut adm = AdmMetadata::empty();
    for (key, value) in fields {
        let text = match value {
            Value::String(text) if !text.is_empty() => text,
            Value::String(_) => {
                return Err(Fault::invalid_param_msg(format!(
                    "`adm.{key}` 不得为空字符串"
                )));
            }
            other => {
                return Err(Fault::invalid_param_msg(format!(
                    "`adm.{key}` 必须是非空字符串, 实际收到 {other}"
                )));
            }
        };
        let slot = match key.as_str() {
            "axml" => &mut adm.axml,
            "bxml" => &mut adm.bxml,
            "sxml" => &mut adm.sxml,
            "chna" => &mut adm.chna,
            other => {
                return Err(Fault::invalid_param_msg(format!(
                    "`adm` 含未知块 `{other}` (合法键: axml / bxml / sxml / chna)"
                )));
            }
        };
        if slot.is_some() {
            return Err(Fault::invalid_param_msg(format!(
                "`adm` 的块 `{key}` 重复给出"
            )));
        }
        *slot = Some(text.as_bytes().to_vec());
    }
    Ok(adm)
}

/// 校验渲染参数（各参数的拒绝规则见下面的分支与模块头）。
pub fn validate(arguments: &Map<String, Value>) -> Result<RenderRequest, Fault> {
    validate_with_sample_rate(arguments, None)
}

/// 与 [`validate`] 同规则，但允许省略 `sampleRate`：此时回落到调用方注入的
pub fn validate_with_sample_rate(
    arguments: &Map<String, Value>,
    project_sample_rate: Option<SampleRate>,
) -> Result<RenderRequest, Fault> {
    validate_with_sample_rate_locale(arguments, project_sample_rate, Locale::ZhCn)
}

/// 本地化版本：参数校验错误按会话语言渲染。
pub fn validate_with_sample_rate_locale(
    arguments: &Map<String, Value>,
    project_sample_rate: Option<SampleRate>,
    locale: Locale,
) -> Result<RenderRequest, Fault> {
    let format_value = arguments.get("format");
    let format = format_value.and_then(Value::as_str).unwrap_or_default();
    let format_index = FORMATS
        .iter()
        .position(|known| *known == format)
        .ok_or_else(|| {
            if format_value.is_none() {
                return fault_json!(invalid_param, format!("缺少 `format`：合法输出格式只有 {}", FORMATS.join(" / ")), "field": "format",
                        "reason": "missingRenderFormat",
                        "supportedFormats": FORMATS,
                        "expected": "one of supportedFormats",
                        "hint": "`format` 是必填项：wav（24-bit PCM 母带）/ rf64 / bw64 / mp3（CBR 192 kbps）/ ogg（Vorbis q4.0）/ flac（24-bit 无损）",);
            }
            fault_json!(invalid_param, format!(
                    "不支持的输出格式 `{format}`：合法值只有 {}",
                    FORMATS.join(" / ")
                ), "field": "format",
                    "reason": "unsupportedRenderFormat",
                    "received": format,
                    "supportedFormats": FORMATS,
                    "expected": "one of supportedFormats",
                    "hint": "把 format 改成 wav / rf64 / bw64 / mp3 / ogg / flac 之一；wav 是默认母带路径",)
        })?;
    if yeban_render::lossy::is_lossy(format) {
        let requested = arguments
            .get("sampleRate")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .or_else(|| project_sample_rate.map(SampleRate::hz));
        if let Some(rate) = requested
            && !yeban_render::lossy::supports_sample_rate(format, rate)
        {
            return Err(fault_json!(invalid_param, format!(
                    "`{format}` 不支持 {rate} Hz：MP3 只接受 MPEG 九种采样率 (8/11.025/12/16/22.05/24/32/44.1/48 kHz), ⛔ 不重采样"
                ), "field": "sampleRate",
                    "reason": "lossyUnsupportedSampleRate",
                    "received": rate,
                    "supportedFormats": [format],
                    "supportedSampleRates": [8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000],
                    "hint": "显式传 sampleRate=44100 或 48000 异率渲染导出（不改工程采样率）；MP3 导出采样率须落 44.1/48 kHz",));
        }
    }
    let sample_rate = match arguments.get("sampleRate") {
        None => project_sample_rate.ok_or_else(|| {
            Fault::invalid_param_msg(
                "`sampleRate` 省略时需要工程采样率; 无工程上下文的直接调用必须显式给出",
            )
        })?,
        Some(value) => {
            let sample_rate_hz = value
                .as_u64()
                .and_then(|hz| u32::try_from(hz).ok())
                .ok_or_else(|| Fault::invalid_param_msg("`sampleRate` 必须是 32 位无符号整数"))?;
            SampleRate::from_hz(sample_rate_hz).map_err(|_| {
                fault_json!(invalid_param, format!(
                    "`sampleRate` 必须是受支持的采样率之一: 44100 / 48000 / 88200 / 96000 / 192000 Hz, 实际收到 {sample_rate_hz}"
                ), "field": "sampleRate",
                    "reason": "sampleRateOutOfRange",
                    "received": sample_rate_hz,
                    "supported": [44100, 48000, 88200, 96000, 192000],)
            })?
        }
    };
    let normalize = match arguments.get("normalize") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`normalize` 必须是布尔值, 实际收到 {other}"
            )));
        }
    };
    let target_lufs_bits = match arguments.get("targetLufs") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => {
            let value = number.as_f64().map_or(f32::NAN, |raw| raw as f32);
            let [low, high] = TARGET_LUFS_RANGE;
            if !value.is_finite() || value < low || value > high {
                return Err(
                    fault_json!(invalid_param, format!("`targetLufs` 必须在 {low}..={high} LUFS 之间且有限, 实际收到 {value}"), "minLufs": low,
                        "maxLufs": high,
                        "reason": "targetLufsOutOfRange",
                        "detail": "低于 BS.1770 的绝对门限 Γa 的读数不可达; 高于 0 LUFS 在 PCM 里不可达",
                        "expected": format!("{low}..={high} LUFS (finite)"),),
                );
            }
            Some(value.to_bits())
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`targetLufs` 必须是数字, 实际收到 {other}"
            )));
        }
    };
    let target_rms_db_bits = match arguments.get("targetRmsDb") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => {
            if target_lufs_bits.is_some() {
                return Err(
                    fault_json!(invalid_param, "`targetRmsDb` 与 `targetLufs` 互斥: 两者都是母带增益伺服目标, 只能给一个", "field": "targetRmsDb",
                        "reason": "targetRmsDbConflictsTargetLufs",
                        "hint": "要 RMS 口径就去掉 targetLufs; 要响度口径就去掉 targetRmsDb",),
                );
            }
            let value = number.as_f64().map_or(f32::NAN, |raw| raw as f32);
            let [low, high] = TARGET_RMS_DB_RANGE;
            if !value.is_finite() || value < low || value > high {
                return Err(
                    fault_json!(invalid_param, format!("`targetRmsDb` 必须在 {low}..={high} dBFS 之间且有限, 实际收到 {value}"), "field": "targetRmsDb",
                        "minRmsDb": low,
                        "maxRmsDb": high,
                        "reason": "targetRmsDbOutOfRange",
                        "expected": format!("{low}..={high} dBFS (finite)"),),
                );
            }
            Some(value.to_bits())
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`targetRmsDb` 必须是数字, 实际收到 {other}"
            )));
        }
    };
    let channels = match arguments.get("channels") {
        None | Some(Value::Null) => 2_u8,
        Some(Value::Number(number)) => match number.as_u64() {
            Some(1) => 1_u8,
            Some(2) => 2_u8,
            _ => {
                return Err(
                    fault_json!(invalid_param, format!("`channels` 必须是 1 (单声道下混) 或 2 (立体声), 实际收到 {number}"), "field": "channels",
                        "reason": "channelsUnsupported",
                        "accepted": [1, 2],),
                );
            }
        },
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`channels` 必须是整数 1 或 2, 实际收到 {other}"
            )));
        }
    };
    let mastering_clipper_bits = match arguments.get("masteringClipper") {
        None | Some(Value::Null) => None,
        Some(Value::Object(fields)) => {
            if target_lufs_bits.is_none() {
                return Err(Fault::invalid_param_msg(
                    "`masteringClipper` 是响度目标施加级的削波段, 必须与 `targetLufs` 同给 (没给目标时没有施加级)",
                ));
            }
            let mut params = mastering::ClipperParams {
                drive_db: 6.0,
                ..mastering::ClipperParams::DEFAULT
            };
            for (key, value) in fields {
                let number = match value {
                    Value::Number(raw) => raw.as_f64().map_or(f32::NAN, |v| v as f32),
                    _ => f32::NAN,
                };
                let slot = match key.as_str() {
                    "driveDb" => &mut params.drive_db,
                    "ceilingDb" => &mut params.ceiling_db,
                    "kneeDb" => &mut params.knee_db,
                    "mix" => &mut params.mix,
                    "oversample" => &mut params.oversample,
                    "curve" => &mut params.curve,
                    other => {
                        return Err(Fault::invalid_param_msg(format!(
                            "`masteringClipper` 含未知子键 `{other}` (合法子键: driveDb / ceilingDb / kneeDb / mix / oversample / curve)"
                        )));
                    }
                };
                if !number.is_finite() {
                    return Err(Fault::invalid_param_msg(format!(
                        "`masteringClipper.{key}` 必须是有限数字, 实际收到 {value}"
                    )));
                }
                *slot = number;
            }
            for (key, value, low, high) in [
                ("driveDb", params.drive_db, 0.0, 24.0),
                ("ceilingDb", params.ceiling_db, -6.0, 0.0),
                ("kneeDb", params.knee_db, 0.0, 6.0),
                ("mix", params.mix, 0.0, 1.0),
            ] {
                if !(low..=high).contains(&value) {
                    return Err(Fault::invalid_param_msg(format!(
                        "`masteringClipper.{key}` 必须在 {low}..={high} 之间, 实际收到 {value}"
                    )));
                }
            }
            if ![1.0, 2.0, 4.0, 8.0].contains(&params.oversample) {
                return Err(Fault::invalid_param_msg(format!(
                    "`masteringClipper.oversample` 必须是 1 / 2 / 4 / 8 之一, 实际收到 {}",
                    params.oversample
                )));
            }
            if ![0.0, 1.0, 2.0].contains(&params.curve) {
                return Err(Fault::invalid_param_msg(format!(
                    "`masteringClipper.curve` 必须是 0 / 1 / 2 之一 (0=soft_knee, 1=tanh, 2=tanh_knee), 实际收到 {}",
                    params.curve
                )));
            }
            Some([
                params.drive_db.to_bits(),
                params.ceiling_db.to_bits(),
                params.knee_db.to_bits(),
                params.mix.to_bits(),
                params.oversample.to_bits(),
                params.curve.to_bits(),
            ])
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`masteringClipper` 必须是对象, 实际收到 {other}"
            )));
        }
    };
    let mastering_limiter_bits = match arguments.get("masteringLimiter") {
        None | Some(Value::Null) => None,
        Some(Value::Object(fields)) => {
            let mut params = mastering::LimiterParams {
                threshold_db: mastering::DEFAULT_TRUE_PEAK_CEILING_DBTP,
                ceiling_db: mastering::DEFAULT_TRUE_PEAK_CEILING_DBTP,
                release_ms: 60.0,
                lookahead: 48.0,
                true_peak: 1.0,
            };
            let mut threshold_explicit = false;
            for (key, value) in fields {
                match key.as_str() {
                    "thresholdDb" => {
                        let number = value.as_f64().map_or(f32::NAN, |v| v as f32);
                        if !number.is_finite() || !(-24.0..=0.0).contains(&number) {
                            return Err(Fault::invalid_param_msg(format!(
                                "`masteringLimiter.thresholdDb` 必须在 -24..=0 之间, 实际收到 {value}"
                            )));
                        }
                        params.threshold_db = number;
                        threshold_explicit = true;
                    }
                    "ceilingDb" => {
                        let number = value.as_f64().map_or(f32::NAN, |v| v as f32);
                        if !number.is_finite() || !(-12.0..=0.0).contains(&number) {
                            return Err(Fault::invalid_param_msg(format!(
                                "`masteringLimiter.ceilingDb` 必须在 -12..=0 之间, 实际收到 {value}"
                            )));
                        }
                        params.ceiling_db = number;
                    }
                    "releaseMs" => {
                        let number = value.as_f64().map_or(f32::NAN, |v| v as f32);
                        if !number.is_finite() || !(5.0..=2000.0).contains(&number) {
                            return Err(Fault::invalid_param_msg(format!(
                                "`masteringLimiter.releaseMs` 必须在 5..=2000 之间, 实际收到 {value}"
                            )));
                        }
                        params.release_ms = number;
                    }
                    "lookahead" => {
                        let number = value.as_f64().map_or(f32::NAN, |v| v as f32);
                        if !number.is_finite() || !(1.0..=192.0).contains(&number) {
                            return Err(Fault::invalid_param_msg(format!(
                                "`masteringLimiter.lookahead` 必须在 1..=192 之间, 实际收到 {value}"
                            )));
                        }
                        params.lookahead = number;
                    }
                    "truePeak" => {
                        params.true_peak = match value {
                            Value::Bool(flag) => {
                                if *flag {
                                    1.0
                                } else {
                                    0.0
                                }
                            }
                            Value::Number(raw) if raw.as_f64() == Some(0.0) => 0.0,
                            Value::Number(raw) if raw.as_f64() == Some(1.0) => 1.0,
                            _ => {
                                return Err(Fault::invalid_param_msg(format!(
                                    "`masteringLimiter.truePeak` 必须是布尔值, 实际收到 {value}"
                                )));
                            }
                        };
                    }
                    other => {
                        return Err(Fault::invalid_param_msg(format!(
                            "`masteringLimiter` 含未知子键 `{other}` (合法子键: thresholdDb / ceilingDb / releaseMs / lookahead / truePeak)"
                        )));
                    }
                }
            }
            if !threshold_explicit {
                params.threshold_db = params.ceiling_db;
            }
            Some([
                params.threshold_db.to_bits(),
                params.ceiling_db.to_bits(),
                params.release_ms.to_bits(),
                params.lookahead.to_bits(),
                params.true_peak.to_bits(),
            ])
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`masteringLimiter` 必须是对象, 实际收到 {other}"
            )));
        }
    };
    let path = match arguments.get("path") {
        None => None,
        Some(Value::String(text)) if !text.trim().is_empty() => {
            Some(store::expand_tilde_path(Path::new(text))?)
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`path` 必须是非空字符串, 实际收到 {other}"
            )));
        }
    };
    let requested_frames = match arguments.get("frames") {
        None => None,
        Some(Value::Number(number)) => Some(
            number
                .as_u64()
                .filter(|frames| *frames > 0)
                .ok_or_else(|| {
                    Fault::invalid_param_msg(format!(
                        "`frames` 必须是 > 0 的整数, 实际收到 {number}"
                    ))
                })?,
        ),
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`frames` 必须是 > 0 的整数, 实际收到 {other}"
            )));
        }
    };
    let (duration_seconds_bits, duration_frames) = match arguments.get("durationSeconds") {
        None => (None, None),
        Some(Value::Number(number)) => {
            let seconds = number.as_f64().unwrap_or(f64::NAN);
            let derived = duration_seconds_frames(seconds, sample_rate.hz()).map_err(
                |rejection| match rejection {
                    DurationSecondsRejection::NotFiniteOrPositive => {
                        fault_json!(invalid_param, format!("`durationSeconds` 必须是 > 0 的有限秒数, 实际收到 {seconds}"), "field": "durationSeconds",
                            "received": seconds,)
                    }
                    DurationSecondsRejection::BelowOneFrame => Fault::invalid_param_msg(format!(
                        "`durationSeconds` = {seconds} 按 {} Hz 换算后是 0 帧; 需要至少 1 帧",
                        sample_rate.hz()
                    )),
                    DurationSecondsRejection::AboveFrameCap { derived_frames } => {
                        fault_json!(invalid_param, format!(
                            "`durationSeconds` = {seconds} 按 {} Hz 换算得到 {derived_frames} 帧, \
                             超过单次上限 {MAX_RENDER_FRAMES} 帧",
                            sample_rate.hz()
                        ), "field": "durationSeconds",
                            "received": seconds,
                            "maxFrames": MAX_RENDER_FRAMES,
                            "sampleRate": sample_rate.hz(),
                            "stateChanged": false,)
                    }
                },
            )?;
            (Some(seconds.to_bits()), Some(derived))
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`durationSeconds` 必须是 > 0 的有限秒数, 实际收到 {other}"
            )));
        }
    };
    let frames = match (requested_frames, duration_frames) {
        (None, None) => None,
        (Some(frames), None) => Some(frames),
        (None, Some(derived)) => Some(derived),
        (Some(frames), Some(derived)) => {
            if derived != frames {
                let seconds = duration_seconds_bits.map_or(0.0, f64::from_bits);
                return Err(fault_json!(invalid_param, format!(
                        "`frames` = {frames} 与 `durationSeconds` = {seconds} 冲突: \
                         按 sampleRate = {} Hz 换算得到 {derived} 帧; 只给一个, \
                         或让两者指向同一个帧数",
                        sample_rate.hz()
                    ), "frames": frames,
                        "durationSeconds": seconds,
                        "durationFrames": derived,
                        "sampleRate": sample_rate.hz(),));
            }
            Some(frames)
        }
    };
    let start_tick = parse_tick_argument(arguments, "startTick")?;
    let end_tick = parse_tick_argument(arguments, "endTick")?;
    validate_tick_range(start_tick, end_tick, None, locale)?;
    if (start_tick.is_some() || end_tick.is_some()) && frames.is_some() {
        return Err(fault_json!(
            invalid_param,
            "`startTick`/`endTick` 与 `durationSeconds`/`frames` 不能同时传入；只选一种导出窗口表示方式",
            "reason": "conflictingRenderRange",
            "startTick": start_tick,
            "endTick": end_tick,
            "frames": frames,
        ));
    }
    let contributions = match arguments.get("contributions") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`contributions` 必须是布尔值, 实际收到 {other}"
            )));
        }
    };
    let automation_detail = match arguments.get("automationDetail") {
        None | Some(Value::Null) => AutomationDetail::Summary,
        Some(Value::String(text)) => match text.as_str() {
            "summary" => AutomationDetail::Summary,
            "full" => AutomationDetail::Full,
            other => {
                return Err(fault_json!(invalid_param, format!(
                        "`automationDetail` 必须是 \"summary\" 或 \"full\", 实际收到 \"{other}\""
                    ), "field": "automationDetail",
                        "received": other,
                        "accepted": ["summary", "full"],));
            }
        },
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`automationDetail` 必须是字符串 \"summary\" 或 \"full\", 实际收到 {other}"
            )));
        }
    };
    // 逐轨差值按 PCM 负载解回样本: 只有 wav / rf64 / bw64 的负载是裸 PCM。
    // mp3 / ogg 是有损编码, flac 虽无损但负载是压缩帧, 同样解不回 PCM
    // 样本 (ISS-MYAC8749-11E733: flac 曾漏过此守卫, 后段报内部算术错误)。
    if contributions && !matches!(FORMATS[format_index], "wav" | "rf64" | "bw64") {
        return Err(fault_json!(invalid_param, format!(
                "`contributions` 只支持无损 PCM 容器 (wav / rf64 / bw64); 当前 format = `{}` 的负载不是裸 PCM, 无法解回样本做逐轨差值",
                FORMATS[format_index]
            ), "field": "contributions",
                "reason": "contributionsRequiresPcmContainer",
                "received": FORMATS[format_index],
                "supportedFormats": ["wav", "rf64", "bw64"],
                "hint": "要么把 format 改成 wav / rf64 / bw64, 要么去掉 contributions",));
    }
    if contributions && (start_tick.is_some() || end_tick.is_some()) {
        return Err(
            fault_json!(invalid_param, "`contributions` 与 `startTick` / `endTick` 不能同时给: 逐轨贡献按全程口径逐轨渲染, 部分渲染只交付一个区间", "contributions": true,
                "startTick": start_tick,
                "endTick": end_tick,),
        );
    }
    let threads_requested = match arguments.get("threads") {
        None => None,
        Some(Value::Number(n)) => match n.as_u64() {
            Some(t) if t >= 1 => Some(t),
            _ => {
                return Err(Fault::invalid_param_msg(format!(
                    "`threads` 必须是正整数, 实际收到 {n}"
                )));
            }
        },
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`threads` 必须是正整数, 实际收到 {other}"
            )));
        }
    };
    let threads = threads_requested.map(|requested| {
        usize::try_from(requested.min(MAX_RENDER_THREADS as u64)).unwrap_or(MAX_RENDER_THREADS)
    });
    let target_true_peak_db_bits = match arguments.get("targetTruePeakDb") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => {
            if target_lufs_bits.is_none() {
                return Err(Fault::invalid_param_msg(
                    "`targetTruePeakDb` 必须与 `targetLufs` 同给",
                ));
            }
            let value = number.as_f64().map_or(f32::NAN, |raw| raw as f32);
            if !value.is_finite() || !(-12.0..=0.0).contains(&value) {
                return Err(Fault::invalid_param_msg(format!(
                    "`targetTruePeakDb` 必须在 -12.0..=0.0 dBTP 之间且有限, 实际收到 {value}"
                )));
            }
            Some(value.to_bits())
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`targetTruePeakDb` 必须是数字, 实际收到 {other}"
            )));
        }
    };
    let tolerance_lu_bits = match arguments.get("toleranceLu") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => {
            if target_lufs_bits.is_none() {
                return Err(Fault::invalid_param_msg(
                    "`toleranceLu` 必须与 `targetLufs` 同给",
                ));
            }
            let value = number.as_f64().map_or(f32::NAN, |raw| raw as f32);
            if !value.is_finite() || !(0.01..=2.0).contains(&value) {
                return Err(Fault::invalid_param_msg(format!(
                    "`toleranceLu` 必须在 0.01..=2.0 LU 之间且有限, 实际收到 {value}"
                )));
            }
            Some(value.to_bits())
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`toleranceLu` 必须是数字, 实际收到 {other}"
            )));
        }
    };
    let max_passes = match arguments.get("maxPasses") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => {
            if target_lufs_bits.is_none() {
                return Err(Fault::invalid_param_msg(
                    "`maxPasses` 必须与 `targetLufs` 同给",
                ));
            }
            let Some(raw) = number.as_u64() else {
                return Err(Fault::invalid_param_msg(format!(
                    "`maxPasses` 必须是 1..=8 的正整数, 实际收到 {number}"
                )));
            };
            if !(1..=8).contains(&raw) {
                return Err(Fault::invalid_param_msg(format!(
                    "`maxPasses` 必须在 1..=8 之间, 实际收到 {raw}"
                )));
            }
            Some(raw as u32)
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`maxPasses` 必须是整数, 实际收到 {other}"
            )));
        }
    };
    let auto_headroom_peak_db_bits = match arguments.get("autoHeadroomPeakDb") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => {
            let value = number.as_f64().map_or(f32::NAN, |raw| raw as f32);
            let (min_db, max_db) = (
                yeban_model::migration::MASTER_AUTO_HEADROOM_MIN_DB,
                yeban_model::migration::MASTER_AUTO_HEADROOM_MAX_DB,
            );
            if !value.is_finite() || !(min_db..=max_db).contains(&f64::from(value)) {
                return Err(Fault::invalid_param_msg(format!(
                    "`autoHeadroomPeakDb` 必须在 -24.0..=12.0 dBFS 之间且有限, 实际收到 {value}"
                )));
            }
            Some(value.to_bits())
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`autoHeadroomPeakDb` 必须是数字, 实际收到 {other}"
            )));
        }
    };
    let disable_corrections = match arguments.get("disableCorrections") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`disableCorrections` 必须是布尔值, 实际收到 {other}"
            )));
        }
    };
    let auto_limiter = match arguments.get("autoLimiter") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`autoLimiter` must be a boolean, got {other}"
            )));
        }
    };
    let tail_seconds_bits = match arguments.get("tailSeconds") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => {
            let v = n.as_f64().unwrap_or(f64::NAN);
            if !v.is_finite() || !(0.0..=30.0).contains(&v) {
                return Err(Fault::invalid_param_msg(format!(
                    "`tailSeconds` must be a finite number in 0..=30, got {v}"
                )));
            }
            Some(v.to_bits())
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`tailSeconds` must be a number, got {other}"
            )));
        }
    };
    validate_tail_vs_range(tail_seconds_bits, start_tick, end_tick, None)?;
    if let Some(frames) = frames {
        frame_ceiling(frames, tail_frames_for(tail_seconds_bits, sample_rate.hz()))?;
    }
    let pre_roll_seconds_bits = match arguments.get("preRollSeconds") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => {
            let v = n.as_f64().unwrap_or(f64::NAN);
            if !v.is_finite() || !(0.0..=10.0).contains(&v) {
                return Err(Fault::invalid_param_msg(format!(
                    "`preRollSeconds` must be a finite number in 0..=10, got {v}"
                )));
            }
            Some(v.to_bits())
        }
        Some(other) => {
            return Err(Fault::invalid_param_msg(format!(
                "`preRollSeconds` must be a number, got {other}"
            )));
        }
    };
    let sample_limits = sfz::parse_sample_limits(arguments)?;
    let adm = parse_adm_metadata(arguments.get("adm"), format)?;
    Ok(RenderRequest {
        format_index,
        sample_rate,
        normalize,
        frames,
        duration_seconds_bits,
        target_lufs_bits,
        target_rms_db_bits,
        channels,
        mastering_clipper_bits,
        mastering_limiter_bits,
        path,
        contributions,
        threads,
        threads_requested,
        sample_format: SampleFormat::Pcm24,
        sample_limits,
        start_tick,
        end_tick,
        section: None,
        adm,
        target_true_peak_db_bits,
        tolerance_lu_bits,
        max_passes,
        auto_headroom_peak_db_bits,
        disable_corrections,
        auto_limiter,
        tail_seconds_bits,
        pre_roll_seconds_bits,
        automation_detail,
    })
}

/// 渲染请求的"工程前提"检查（无活跃工程 → `NO_ACTIVE_PROJECT`）。
pub fn require_project(project: Option<&YebanProjectV1>) -> Result<(), Fault> {
    if project.is_none() {
        return Err(Fault::no_active_project("没有活跃工程, 无法渲染母带"));
    }
    Ok(())
}

/// 一条**采样器轨**的实测读数（进响应 `data.sources[].sampler`，⭐ `#221`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SamplerReport {
    /// 绑定的路径（模型里的原样字符串）。
    pub path: String,
    /// 实际读的那份 SFZ 文件（路径解析后的绝对/相对形态）。
    pub resolved_path: String,
    /// SFZ 区域总数。
    pub regions: usize,
    /// ⭐ **引擎摊平口径**的静音区域数（缺样本 ＋ 内建静音；决定该轨是否发声）。
    pub silent_regions: usize,
    /// ⭐ P1 按需装载：本次渲染因判定为不会发声而跳过解码的区域数。
    pub skipped_regions: usize,
    /// 排程进采样器的音符数。
    pub notes: u64,
    /// 没匹配到任何区域的音符数（合法：该音高在这份 SFZ 里不发声）。
    pub notes_unmatched: u64,
    /// 用文件样本发声的音符数。
    pub notes_using_file_sample: u64,
    /// ⭐ `#274`：有命中区域、但**没有任何已解码样本**的音符数（引擎静音 ＋ 计数）。
    pub notes_without_sample: u64,
    /// 落在内建静音区域上的音符数。
    pub notes_using_builtin_silence: u64,
    /// 落在要求循环的区域上的音符数（⭐ `#274` 起引擎**真的**展开循环；这仍是读数）。
    pub notes_looping: u64,
    /// 真的读到的样本文件来源（升序去重）。
    pub sample_sources: Vec<String>,
    /// 读失败的样本文件（升序去重）。
    pub sample_failures: Vec<String>,
    /// 累计解码帧数。
    pub sample_frames_loaded: u64,
    /// 本次装载是否命中样本读盘上界（MCP 侧的三条上限；⛔ 不是"静默截断"）。
    pub sample_reads_truncated: bool,
    /// ⭐ 因上限被跳过的**结构化**记账（按上限分计；与装载回执的
    pub sample_truncation: sfz::SampleTruncation,
    /// ⭐ 因上限命中而静音的区域数（装载口径；与引擎摊平口径的
    pub budget_silent_regions: usize,
    /// 命中的区域里声明了 `ampeg_*` 的个数（⭐ `#274` 起引擎**应用**包络；这仍是读数，
    pub regions_with_envelope: u64,
    /// ⭐ `#274`：**真的解码成功**的去重样本数（＝ 提供表长度；引擎摊平口径）。
    pub decoded_samples: usize,
    /// ⭐ 第五份报告 A-2 起的新口径：**文件不存在**的样本路径（升序去重）。
    pub missing_sample_paths: Vec<String>,
    /// ⭐ 第五份报告 A-2：**未加载**的样本路径（升序去重）：按需装载未触达
    pub not_loaded_sample_paths: Vec<String>,
    /// ⭐ 第五份报告 A-2：读失败里**格式不受支持**的路径数（单位：条）。
    pub unreadable_unsupported: usize,
    /// T-FIX-2020926：SFZ 解析器降级/钳位告警（含被跳过的 #include 点名）。
    pub parser_warnings: Vec<String>,
    /// ⭐ 第五份报告 A-2：读失败里**其余读不动**的路径数（单位：条）。
    pub unreadable_other: usize,
    /// ⭐ T-FIX-1137：**沙箱拒绝**的样本路径（升序去重）：`sample=` 原样字符串。
    pub escaped_sample_paths: Vec<String>,
    /// ⭐ T-FIX-1137：读失败里**沙箱拒绝**的路径数（单位：条）。
    pub unreadable_escape: usize,
    /// ⭐ 本次装载用的**样本读取预算**（`null` 字段 ＝ 不限）。
    pub budget: sfz::SampleLimits,
    /// ⭐ `#274`：**声部窃取**数（引擎 SFZ 声部池 16 槽；池满 ⇒ 窃取最老的声部）。
    pub voice_steals: u64,
    /// ⭐ T-FIX-1085：采样器在**乐器初值**下的 CC 门控普查（与
    pub cc_gate_census: sfz::CcGateCensus,
}

impl SamplerReport {
    /// ⭐ 与 app 的 `--export-wav` **同形**的 `sfz(...)` 读数行（`#221` 判据 3/4 直接比它）。
    #[must_use]
    pub fn label(&self) -> String {
        let missing: Vec<&str> = self
            .missing_sample_paths
            .iter()
            .map(String::as_str)
            .collect();
        let not_loaded: Vec<&str> = self
            .not_loaded_sample_paths
            .iter()
            .map(String::as_str)
            .collect();
        let escaped: Vec<&str> = self
            .escaped_sample_paths
            .iter()
            .map(String::as_str)
            .collect();
        format!(
            "sfz(tracks=1 regions={} samples={} silent={} missing={missing:?} \
             not_loaded={not_loaded:?} escaped={escaped:?} \
             unreadable(not_found={},unsupported={},other={},escape={}))",
            self.regions,
            self.decoded_samples,
            self.silent_regions,
            self.missing_sample_paths.len(),
            self.unreadable_unsupported,
            self.unreadable_other,
            self.unreadable_escape,
        )
    }

    /// 进响应的 JSON 形状。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "path": self.path,
            "resolvedPath": self.resolved_path,
            "regions": self.regions,
            "silentRegionCount": self.silent_regions,
            "ccGateCensus": self.cc_gate_census.to_value(),
            "skippedRegions": self.skipped_regions,
            "notes": self.notes,
            "notesUnmatched": self.notes_unmatched,
            "notesUsingFileSample": self.notes_using_file_sample,
            "notesWithoutSample": self.notes_without_sample,
            "notesUsingBuiltinSilence": self.notes_using_builtin_silence,
            "notesLooping": self.notes_looping,
            "sampleSources": self.sample_sources,
            "sampleFailures": self.sample_failures,
            "sampleFramesLoaded": self.sample_frames_loaded,
            "sampleReadsTruncated": self.sample_reads_truncated,
            "sampleTruncation": self.sample_truncation.to_value(self.budget),
            "budgetSilentRegionCount": self.budget_silent_regions,
            "sampleLimits": self.budget.to_value(),
            "regionsWithEnvelope": self.regions_with_envelope,
            "decodedSamples": self.decoded_samples,
            "parserWarnings": self.parser_warnings,
            "parserWarningCount": self.parser_warnings.len(),
            "missingSamplePaths": self.missing_sample_paths,
            "notLoadedSamplePaths": self.not_loaded_sample_paths,
            "unreadable": {
                "notFound": self.missing_sample_paths.len(),
                "unsupported": self.unreadable_unsupported,
                "other": self.unreadable_other,
            },
            "voiceSteals": self.voice_steals,
            "label": self.label(),
        })
    }
}

/// 一个因资产字节缺失而没有进入母带的音频片段摆放。
#[derive(Clone, Debug)]
pub struct MissingAudioAsset {
    /// 路由图节点身份（= 音轨身份）。
    pub node: EntityId,
    /// 音轨名（人眼可读）。
    pub track: String,
    /// 资产内容的 SHA-256（CAS 键）。
    pub hash: String,
    /// `clip_pool` 里的片段身份。
    pub clip_id: EntityId,
    /// 时间线上的摆放身份（同一片段可被摆多次）。
    pub placement_id: EntityId,
    /// 工程 `assets` 索引里的原始路径（仅留痕，不参与寻址）。
    pub original_path: String,
}

/// 一个源节点的渲染报告（进响应 `data.sources`）。
#[derive(Clone, Debug)]
pub struct SourceReport {
    /// 路由图节点身份（= 音轨身份）。
    pub node: EntityId,
    /// 音轨名（人眼可读）。
    pub track: String,
    /// 音频源种类（见 [`SOURCE_KIND`] 一族）。
    pub kind: &'static str,
    /// 是否可闻（`mute` / `solo` 判定之后的结论）。
    pub audible: bool,
    /// 排程的音符数。
    pub notes: u64,
    /// **真的参与渲染**的音频片段摆放数（不含被静音或被登记的）。
    pub audio_clips: u64,
    /// 因为资产字节不在会话池里而**没有**渲染的音频片段摆放数。
    pub audio_clips_unrendered: u64,
    /// 因为所在音轨被 `mute` / `solo` 门控而没有渲染的音频片段摆放数
    pub audio_clips_gated: u64,
    /// 可闻轨上因资产字节缺失而没有渲染的每一个摆放（警告 `missingAudioAssets`
    pub missing_audio_assets: Vec<MissingAudioAsset>,
    /// 被 [`yeban_model::MidiNote::triggers`] 的**确定性**概率判定判为"不触发"、
    pub notes_silenced: u64,
    /// 被**连击**细分的音符数（`ratchet > 1` 的、且真的进了排程的音符）。
    pub notes_ratcheted: u64,
    /// 这些连击音符一共产生了多少个脉冲（每个 ≥ 2）。
    pub ratchet_pulses: u64,
    /// 该源贡献的时间轴末端（tick）。
    pub end_tick: u64,
    /// ⭐ `#225`：这个源节点输出的**样本峰值**（`max |sample|`，线性幅度，两声道合计）。
    pub peak: f32,
    /// ⭐ 采样器绑定（`TrackV3.sampler`）的实测读数；`None` = 这条轨没有绑采样器。
    pub sampler: Option<SamplerReport>,
}

impl SourceReport {
    /// 进响应的 JSON 形状。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "node": self.node.to_canonical_string(),
            "track": self.track.clone(),
            "kind": self.kind,
            "audible": self.audible,
            "notes": self.notes,
            "audioClips": self.audio_clips,
            "audioClipsUnrendered": self.audio_clips_unrendered,
            "audioClipsGated": self.audio_clips_gated,
            "notesSilenced": self.notes_silenced,
            "notesRatcheted": self.notes_ratcheted,
            "ratchetPulses": self.ratchet_pulses,
            "endTick": self.end_tick,
            "peak": self.peak,
            "peakDbfs": json_f32(math::amplitude_dbfs(self.peak)),
            "sampler": self.sampler.as_ref().map(SamplerReport::to_value),
        })
    }
}

/// 一个音频资产的**实测**事实（进响应 `data.audio.assets`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioAssetReport {
    /// CAS 键（`assets/{sha256}`）。
    pub hash: String,
    /// 会话池里有没有它的字节。
    pub bytes_present: bool,
    /// 工程 `assets` 索引里有没有它的声明。
    pub declared_in_index: bool,
    /// 魔数嗅探出的容器形态（**报告用**，不是裁决）。
    pub container: &'static str,
    /// 解码器实际产出的样本格式（`S16`/`F32`/…；未解码时为 `"unknown"`）。
    pub pcm_format: &'static str,
    /// 素材声道数。
    pub source_channels: u16,
    /// 素材采样率 (Hz)。
    pub source_sample_rate: u32,
    /// 素材帧数。
    pub source_frames: u64,
    /// 渲染管线采样率 (Hz)。
    pub target_sample_rate: u32,
    /// 是否真的做了重采样。
    pub resampled: bool,
    /// 声道布局（[`clip_math::ChannelLayout::name`]）。
    pub channel_layout: &'static str,
    /// 编码器前置延迟（容器上报表，帧）。
    pub encoder_delay_frames: Option<u32>,
    /// 编码器尾部填充（容器上报表，帧）。
    pub encoder_padding_frames: Option<u32>,
    /// 实际**丢掉**的帧数（`delay + padding` 中真正落在素材内的部分）。
    pub trimmed_frames: u64,
    /// 进入渲染的帧数（裁剪之后）。
    pub rendered_frames: u64,
    /// 原始资产字节数。
    pub bytes: usize,
    /// 引用这个资产的**参与渲染**的片段摆放数。
    pub clips: u64,
}

impl AudioAssetReport {
    /// 进响应的 JSON 形状。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "hash": self.hash.clone(),
            "bytesPresent": self.bytes_present,
            "declaredInIndex": self.declared_in_index,
            "container": self.container,
            "pcmFormat": self.pcm_format,
            "sourceChannels": self.source_channels,
            "sourceSampleRate": self.source_sample_rate,
            "sourceFrames": self.source_frames,
            "targetSampleRate": self.target_sample_rate,
            "resampled": self.resampled,
            "channelLayout": self.channel_layout,
            "encoderDelayFrames": self.encoder_delay_frames,
            "encoderPaddingFrames": self.encoder_padding_frames,
            "trimmedFrames": self.trimmed_frames,
            "renderedFrames": self.rendered_frames,
            "bytes": self.bytes,
            "clips": self.clips,
        })
    }
}

/// 一条自动化泳道的**只读**读数（`data.automation.tracks[].lanes[]`）。
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationLaneReport {
    /// 目标变体名（`TrackVolume` / `TrackPan` / `SendGain` / `DeviceParam` / `Macro`）。
    pub target: &'static str,
    /// 采样点数。
    pub points: usize,
    /// `readEnabled` 开关。
    pub read_enabled: bool,
    /// 写模式（`Off` / `Write` / `Touch` / `Latch`）。
    pub write_mode: &'static str,
    /// 目标的静态值（dB / 双极 / 归一化；不可对账时为 `None`）。
    pub static_value: Option<f32>,
    /// 本渲染器是否消费该目标。
    pub supported: bool,
    /// 是否有可求值点（有点且读开关打开）。
    pub evaluable: bool,
    /// 是否真的被应用到这次渲染。
    pub applied: bool,
    /// 首点 tick。
    pub first_tick: Option<u64>,
    /// 末点 tick。
    pub last_tick: Option<u64>,
    /// 首点值。
    pub first_value: Option<f32>,
    /// 末点值。
    pub last_value: Option<f32>,
    /// ⭐ `#263`：`DeviceParam` 的**序数地址**此刻解析到的设备身份（其它目标为 `None`）。
    pub resolved_device_id: Option<EntityId>,
    /// ⭐ `#263`：解析到的参数名**原文**（解析失败 / 非设备参数为 `None`）。
    pub resolved_param_name: Option<String>,
    /// ⭐ `#263`：未解析（或名字不在白名单）的**原因串**；`None` = 完全解析且支持。
    pub unresolved: Option<&'static str>,
}

impl AutomationLaneReport {
    /// 进响应的 JSON 形状。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "target": self.target,
            "points": self.points,
            "readEnabled": self.read_enabled,
            "writeMode": self.write_mode,
            "staticValue": json_f32(self.static_value),
            "supported": self.supported,
            "evaluable": self.evaluable,
            "applied": self.applied,
            "firstTick": self.first_tick,
            "lastTick": self.last_tick,
            "firstValue": json_f32(self.first_value),
            "lastValue": json_f32(self.last_value),
            "resolvedDeviceId": self.resolved_device_id.map(|id| id.to_canonical_string()),
            "resolvedParamName": self.resolved_param_name,
            "unresolved": self.unresolved,
        })
    }
}

/// 一条音轨的自动化读数（`data.automation.tracks[]`）。
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationTrackReport {
    /// 音轨身份。
    pub node: EntityId,
    /// 音轨名。
    pub track: String,
    /// 泳道（按目标序）。
    pub lanes: Vec<AutomationLaneReport>,
}

impl AutomationTrackReport {
    /// 进响应的 JSON 形状。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "node": self.node.to_canonical_string(),
            "track": self.track.clone(),
            "lanes": self.lanes.iter().map(AutomationLaneReport::to_value).collect::<Vec<_>>(),
        })
    }
}

/// `data.automation`：**音量自动化**在这次渲染里的全部读数。
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationReport {
    /// 有泳道的音轨（按 `EntityId` 升序；没有泳道的轨不出现）。
    pub tracks: Vec<AutomationTrackReport>,
    /// 泳道总数（含空泳道与关掉的泳道）。
    pub lanes: usize,
    /// 有可求值点的泳道数。
    pub evaluable: usize,
    /// 真的被应用的泳道数。
    pub applied: usize,
    /// 有可求值点、但本渲染器不消费的泳道数（⇒ 调用方登记 `automationLanes`）。
    pub unsupported: usize,
}

impl AutomationReport {
    /// 扫描工程，生成读数。
    #[must_use]
    pub fn from_project(
        project: &YebanProjectV1,
        source_nodes: &[EntityId],
        rendered_edges: &[EntityId],
        rendered_nodes: &[EntityId],
    ) -> Self {
        let mut tracks = Vec::with_capacity(project.tracks.len());
        let mut lanes = 0usize;
        let mut evaluable = 0usize;
        let mut applied = 0usize;
        let mut unsupported = 0usize;
        for track in project.tracks.values() {
            let mut lane_reports = Vec::with_capacity(track.automation_lanes.len());
            for (target, lane) in &track.automation_lanes {
                lanes += 1;
                let is_evaluable = lane.read_enabled && !lane.points.is_empty();
                if is_evaluable {
                    evaluable += 1;
                }
                let supported = yeban_render::automation::unsupported_lane_reason(
                    project,
                    target,
                    source_nodes,
                    rendered_edges,
                    rendered_nodes,
                )
                .is_none();
                let is_applied = is_evaluable && supported;
                if is_applied {
                    applied += 1;
                }
                if is_evaluable && !supported {
                    unsupported += 1;
                }
                let ordered = lane.points_in_tick_order();
                let first = ordered.first().copied();
                let last = ordered.last().copied();
                let (resolved_device_id, resolved_param_name, unresolved) = match target {
                    AutomationTarget::DeviceParam {
                        track_id,
                        slot_index,
                        param_index,
                    } => {
                        match resolve_device_param(project, *track_id, *slot_index, *param_index) {
                            Ok(resolved) => {
                                let reason = resolved.unresolved_reason();
                                (Some(resolved.device_id), Some(resolved.param_name), reason)
                            }
                            Err(reason) => (None, None, Some(reason.as_str())),
                        }
                    }
                    AutomationTarget::TrackVolume { .. }
                    | AutomationTarget::TrackPan { .. }
                    | AutomationTarget::SendGain { .. }
                    | AutomationTarget::Macro { .. }
                    | AutomationTarget::MidiCc { .. } => (None, None, None),
                };
                lane_reports.push(AutomationLaneReport {
                    target: automation_target_name(*target),
                    points: lane.points.len(),
                    read_enabled: lane.read_enabled,
                    write_mode: automation_write_mode_name(lane.write_mode),
                    static_value: target.static_value(project).ok(),
                    supported,
                    evaluable: is_evaluable,
                    applied: is_applied,
                    first_tick: first.map(|point| point.tick),
                    last_tick: last.map(|point| point.tick),
                    first_value: first.map(|point| point.value),
                    last_value: last.map(|point| point.value),
                    resolved_device_id,
                    resolved_param_name,
                    unresolved,
                });
            }
            if !lane_reports.is_empty() {
                tracks.push(AutomationTrackReport {
                    node: track.id,
                    track: track.name.clone(),
                    lanes: lane_reports,
                });
            }
        }
        Self {
            tracks,
            lanes,
            evaluable,
            applied,
            unsupported,
        }
    }

    /// 进响应的 JSON 形状（兼容入口：全量逐轨详情）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        self.to_value_with_detail(AutomationDetail::Full)
    }

    /// 按调用方请求的粒度组装 `data.automation`。
    ///
    /// `summary` 只序列化未成功应用的 lanes（`evaluable && !applied`），
    /// 已成功应用的逐轨详情不逐轨构造大对象，静态能力名册
    /// `appliedDeviceParamNames` 一并折叠（const 全量在 outputSchema 声明）；
    /// 折叠数量和取回参数在 `detailHint` / `tracksOmitted*` 中响亮标明。
    #[must_use]
    pub fn to_value_with_detail(&self, detail: AutomationDetail) -> Value {
        let full = detail == AutomationDetail::Full;
        let mut tracks = Vec::new();
        let mut included_lanes = 0usize;
        for track in &self.tracks {
            if full {
                included_lanes += track.lanes.len();
                tracks.push(track.to_value());
                continue;
            }
            let lanes: Vec<Value> = track
                .lanes
                .iter()
                .filter(|lane| lane.evaluable && !lane.applied)
                .map(AutomationLaneReport::to_value)
                .collect();
            if lanes.is_empty() {
                continue;
            }
            included_lanes += lanes.len();
            tracks.push(serde_json::json!({
                "node": track.node.to_canonical_string(),
                "track": &track.track,
                "lanes": lanes,
            }));
        }
        let returned_tracks = tracks.len();
        let omitted_tracks = self.tracks.len().saturating_sub(returned_tracks);
        let omitted_lanes = self.lanes.saturating_sub(included_lanes);
        // summary 同时折叠静态能力名册 appliedDeviceParamNames（编译期 const，
        // 全量已在 tools/list 的 outputSchema 中以 const 声明；每份回执重复携带
        // 约 2.5 KB，曾把试听 outputPath 回执顶过其 <10 KB 契约）。full 照常返回。
        let detail_hint = match detail {
            AutomationDetail::Full => "全量逐轨逐 lane 详情已返回（automationDetail:\"full\"）；传 automationDetail:\"summary\" 可折叠已成功应用的逐轨详情以缩小响应".to_owned(),
            AutomationDetail::Summary if omitted_lanes > 0 || omitted_tracks > 0 => format!(
                "data.automation.tracks 已按 summary 折叠：仅保留未成功应用的 lanes（返回 {returned_tracks}/{} 轨、{included_lanes}/{} 条泳道，省略 {omitted_tracks} 轨/{omitted_lanes} 条已成功应用泳道的逐轨详情），静态名册 appliedDeviceParamNames 一并折叠（const 全量见 tools/list 的 outputSchema）；需要全量请以 automationDetail:\"full\" 重新调用 yeban_render_master",
                self.tracks.len(),
                self.lanes,
            ),
            AutomationDetail::Summary => "data.automation 按 summary 返回：无可省略的已成功应用逐轨详情，静态名册 appliedDeviceParamNames 已折叠（const 全量见 tools/list 的 outputSchema）；传 automationDetail:\"full\" 取全量".to_owned(),
        };
        let mut value = serde_json::json!({
            "wired": true,
            "evaluator": "YebanProjectV1::automation_value_at",
            "targetsSupported": TARGETS_SUPPORTED,
            "targetsUnsupported": TARGETS_UNSUPPORTED,
            "granularity": {
                "blockSize": L1_BLOCK_SIZE,
                "curve": "每块起点取一次曲线值 (tick = floor(frame * PPQ * bpm / (rate * 60)))",
                "smoothing": "TrackVolume/SendGain/TrackPan 块内 5ms 低通; DeviceParam 仅块边界 set_params",
            },
            "domainTransfer": {
                "ratio": "db_to_linear(自动化 dB)/db_to_linear(静态 dB); TrackPan/DeviceParam 不换域",
                "adr": "R55",
                "denominator": "静态值 (非 mute/solo 后增益)",
            },
            "smoother": "yeban_dsp::ParamSmoother",
            "timeConstantSeconds": 0.005,
            "detail": detail.as_str(),
            "tracksTotal": self.tracks.len(),
            "tracksReturned": returned_tracks,
            "tracksOmitted": omitted_tracks,
            "tracksOmittedLanes": omitted_lanes,
            "detailHint": detail_hint,
            "lanes": self.lanes,
            "evaluableLanes": self.evaluable,
            "appliedLanes": self.applied,
            "unsupportedLanes": self.unsupported,
            "tracks": tracks,
        });
        if full {
            value["appliedDeviceParamNames"] = serde_json::json!(APPLIED_DEVICE_PARAM_NAMES);
        }
        value
    }
}

/// 目标变体的稳定名字（读数用；与 `yeban_edit_automation` 的词表同字）。
#[must_use]
fn automation_target_name(target: AutomationTarget) -> &'static str {
    match target {
        AutomationTarget::TrackVolume { .. } => "TrackVolume",
        AutomationTarget::TrackPan { .. } => "TrackPan",
        AutomationTarget::SendGain { .. } => "SendGain",
        AutomationTarget::DeviceParam { .. } => "DeviceParam",
        AutomationTarget::Macro { .. } => "Macro",
        AutomationTarget::MidiCc { .. } => "MidiCc",
    }
}

/// ⭐ s32：[`AutomationTarget`] 五个变体的**唯一名册** —— 上面的
pub const TARGET_VALUES: [&str; 6] = [
    "TrackVolume",
    "TrackPan",
    "SendGain",
    "DeviceParam",
    "Macro",
    "MidiCc",
];

/// 本渲染器**消费**的目标（= [`TARGET_VALUES`] 去掉 [`TARGETS_UNSUPPORTED`]；判据钉这个等式）。
pub const TARGETS_SUPPORTED: [&str; 5] = [
    "TrackVolume",
    "TrackPan",
    "SendGain",
    "DeviceParam",
    "MidiCc",
];

/// 有可求值点、但本渲染器**不消费**的目标（⇒ 调用方登记 `automationLanes`，见模块表的 `#243` 行）。
pub const TARGETS_UNSUPPORTED: [&str; 1] = ["Macro"];

/// 写模式的稳定名字（规范名对照表在 `notes` 单源定义，此处只转发）。
#[must_use]
fn automation_write_mode_name(mode: AutomationWriteMode) -> &'static str {
    super::notes::lane_write_mode_name(mode)
}

/// ⭐ `ADR-0020`：一条轨对母带的**贡献读数**（"拿掉它，母带变了多少"）。
pub struct TrackContribution {
    /// 被静音的那条轨。
    pub track_id: EntityId,
    /// 轨名（响应里便于人读；⛔ 不参与寻址）。
    pub name: String,
    /// 渲染**之前**这条轨已经是 `mute = true`（贡献无法判定 ⇒ 两个差值为 `null`）。
    pub already_muted: bool,
    /// 渲染时该轨是否处于冻结状态（冻结轨使用缓存渲染，参与贡献口径一致披露）。
    pub frozen: bool,
    /// 母带样本差值的 RMS（dBFS）；`null` = 一个 24-bit 样本都没变。
    pub delta_rms_dbfs: Option<f64>,
    /// 母带样本差值的峰值（dBFS）；`null` = 一个 24-bit 样本都没变。
    pub delta_peak_dbfs: Option<f64>,
    /// 差值为 `null` 时的原因（`muted` / `soloExcluded` / `emptyTrack` / `noAudibleEffect`）。
    pub reason: Option<&'static str>,
}

impl TrackContribution {
    /// 响应里的形状。
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "trackId": self.track_id.to_canonical_string(),
            "name": self.name,
            "alreadyMuted": self.already_muted,
            "frozen": self.frozen,
            "deltaRmsDbfs": self.delta_rms_dbfs,
            "deltaPeakDbfs": self.delta_peak_dbfs,
            "reason": self.reason,
        })
    }
}

pub use yeban_model::render_range::RenderRange;

/// 渲染产物：**已经编码好的容器字节** + 全部实测数字。
pub struct RenderArtifact {
    /// 已校验的请求（响应里原样回显）。
    pub request: RenderRequest,
    /// 产物路径（原子落盘的目标）。
    pub path: PathBuf,
    /// 实际交付容器（`wav` 在超过 4 GiB 时会被 `yeban-render` 升级为 RF64；
    pub container: ContainerName,
    /// 采样率 (Hz)。
    pub sample_rate: u32,
    /// 声道数。
    pub channels: usize,
    /// 位深。
    pub bit_depth: u16,
    /// 帧数。
    pub frames: u64,
    /// 处理块数。
    pub blocks: u64,
    /// 处理块大小。
    pub block_size: usize,
    /// 头部字节数（含容器前缀与全部 chunk 头）。
    pub header_bytes: usize,
    /// 音频负载字节数（`frames * channels * bit_depth / 8`）。
    pub payload_bytes: usize,
    /// 整份文件字节（头部 + 负载 + 偶数补位）。
    pub bytes: Vec<u8>,
    /// 整份文件的 SHA-256（十六进制）。
    pub sha256: String,
    /// 母带最终样本的 DC 偏移 / 相位兼容性实测读数。
    pub stereo_dc: StereoDcMetrics,
    /// 渲染时生效的轨 solo 身份（文本，供导出回执核对试听残留）。
    pub solo_track_ids: Vec<String>,
    /// 渲染时生效的摆放 solo 身份（文本）。
    pub solo_clip_ids: Vec<String>,
    /// 冻结轨披露：工程里处于冻结状态的轨身份/名称。
    pub frozen_tracks: Vec<Value>,
    /// 本次渲染真的烘焙并替代轨源的冻结轨（trackId/digest/frames）。
    pub frozen_bakes: Vec<Value>,
    /// 母带**样本**的位级 SHA-256（对每个 `f32` 的 IEEE-754 位型）。
    pub master_digest: String,
    /// 最长延迟关键路径（帧）[ARCH-PDC-001]。
    pub longest_path_frames: u32,
    /// 渲染计划里的节点数（剪枝后）。
    pub node_count: usize,
    /// 源节点（**建了源**的那些：至少有一个可发声摆放，或绑了采样器/外部乐器）。
    pub source_nodes: Vec<EntityId>,
    /// ⭐ **空轨**：图里是源节点、但没有任何可发声内容（没有摆放、或 MIDI 摆放
    pub empty_source_nodes: Vec<EntityId>,
    /// 每个源节点的报告。
    pub sources: Vec<SourceReport>,
    /// ⭐ `ADR-0020`：逐轨贡献读数；`None` = 调用方没要（`contributions` 缺省）。
    pub contributions: Option<Vec<TrackContribution>>,
    /// ⭐ 部分渲染区间；`None` = 全程渲染（响应里没有 `renderRange` 键 ⇒
    pub render_range: Option<RenderRange>,
    /// 末端尾帧淡出实际施加的帧数（0 = 未施加/尾帧静音无-op；
    /// ISS-MY9ZCSCW-F5E61E：区间渲染末端 ~5ms 半余弦 fade 必须在
    /// `renderRange.tailFade` 披露，不得与逐字节相同声明矛盾）。
    pub tail_fade_frames: u64,
    /// **真的参与渲染**的音频片段摆放数（全部源节点合计）。
    pub audio_clips: u64,
    /// 因为资产字节不在会话池里而**没有**渲染的音频片段摆放数（全部源节点合计）。
    pub audio_clips_unrendered: u64,
    /// 被**确定性**概率判定判为"不触发"、因而不发声的 MIDI 音符数
    pub notes_silenced: u64,
    /// 被**连击**细分的 MIDI 音符数（全部源节点合计，`ratchet > 1` 的排程音符）。
    pub notes_ratcheted: u64,
    /// 连击一共产生了多少个脉冲（全部源节点合计）。
    pub ratchet_pulses: u64,
    /// 这次渲染**实际使用**的工程随机种子（`YebanProjectV1::rng_seed`）。
    pub rng_seed: u64,
    /// 每个被引用的音频资产的实测事实（键序 = 哈希字典序）。
    pub audio_assets: Vec<AudioAssetReport>,
    /// 进入母带总线插入链与推子之前的浮点求和峰值（线性幅度；> 1.0 表示 > 0 dBFS 未削波余量）。
    pub pre_master_peak: f32,
    /// 进入母带总线插入链与推子之前的浮点求和峰值（dBFS；全零信号为 `None`）。
    pub pre_master_peak_db: Option<f32>,
    /// 归一化前的峰值。
    pub peak_before: f32,
    /// 归一化后的峰值（未请求归一化时等于 `peak_before`）。
    pub peak_after: f32,
    /// ⭐ #175（#174 坑⑧）：会被 24-bit 量化器**钳住**的样本数。
    pub clipped_samples: u64,
    /// ⭐ #175：**真峰值**（dBTP；`0.0` = 满量程，正值 = 超过满量程 ⇒ 可能削波）。
    pub true_peak_dbtp: Option<f32>,
    /// ⭐ #175：**余量**（dB）= `-truePeakDbtp`。
    pub headroom_db: Option<f32>,
    /// ⭐ `#225`：**结果质量**提示（`data.warnings[]`，非阻断）。
    pub warnings: Vec<Value>,
    /// ⭐ `T-FIX-504`：本渲染里**真的执行**的插件设备（`轨名: 设备名 [乐器|效果器]`）。
    pub plugins_executed: Vec<String>,
    /// ⭐ `T-FIX-504`：本渲染里**没有执行**的插件设备（同形 ＋ `(未执行: 原因)`）。
    pub plugins_not_executed: Vec<String>,
    /// 归一化是否真的改变了样本。
    pub normalize_applied: bool,
    /// ⭐ T-FIX-1156：为守住 [`NORMALIZE_TRUE_PEAK_CEILING_DBTP`] 追加的真峰值 trim（dB）。
    pub normalize_true_peak_trim_db: Option<f32>,
    /// 归一化的补充说明（全零信号等边界）。
    pub normalize_note: Option<&'static str>,
    /// **实测**的门限积分响度 + 对 `targetLufs` 的判定（给了目标时含施加结果）。
    pub loudness: LoudnessTarget,
    /// RMS 实测与 `targetRmsDb` 判定（进响应 `data.rms`）。
    pub rms: RmsReport,
    /// `bext` 的 `OriginatorReference`（工程 ULID，`ARCH-FMT-001` 要求的映射）。
    pub originator_reference: String,
    /// `bext` 的 `OriginationDate` —— 取自**工程创建时刻**
    pub origination_date: String,
    /// `bext` 的 `OriginationTime` —— 同 [`Self::origination_date`]。
    pub origination_time: String,
    /// `bext` 的 `CodingHistory`（写进文件的那一份）。
    pub coding_history: String,
    /// 工程内容摘要（渲染输入的指纹，用于溯源）。
    pub project_digest: String,
    /// 渲染时刻（注入时钟的 Unix 毫秒）。
    pub rendered_at_unix_ms: u64,
    /// ⭐ 音量自动化（`TrackVolume`）的逐泳道读数。
    pub automation: AutomationReport,
    /// ⭐ `#315`：**真的被当成普通音频边求和进母带**的侧链边条数（读数，⛔ 不改音频）。
    pub sidechain_edges_summed_as_ordinary_audio: usize,
    /// ⭐ `#315`：路由图里**声明**了多少条侧链边（含被剪枝 / 悬挂、到不了 master 的）。
    pub sidechain_edges_in_routing_graph: usize,
    /// ⭐ 侧链键输入（v1）：**声明了、但没有键输入路径**的侧链边条数。
    pub sidechain_edges_declared_without_key_input: usize,
    /// ⭐ 逐件＋侧链期 4：**lane 级**侧链边里被求值的条数（同轨
    pub sidechain_lane_edges_evaluated: usize,
    /// 逐件链（per-lane）读数：工程里全部音轨共声明了多少条逐件链组。
    pub lane_chains_declared: usize,
    /// 逐件链读数：声明了、但本次渲染没有应用的逐件链组数（期 3）。
    pub lane_chains_unapplied: usize,
    /// 明确没渲染的部分（键序字典序，来自 `BTreeSet`）。
    pub unsupported: BTreeSet<&'static str>,
    /// 每个"没渲染"部分的出现次数。
    pub unsupported_counts: BTreeMap<&'static str, u64>,
    /// REQ-03: 本次实际渲染时长（秒）。
    pub effective_duration_seconds: f64,
    /// REQ-03: 渲染时长来源（`request.durationSeconds` / `request.frames` / `project.exportEnd.*` / `auto.lastNote`）。
    pub duration_source: &'static str,
    /// 实际超出工程内容末端的尾长（秒；无隐式尾，仅 tailSeconds / 显式请求 / exportEnd 造成）。
    pub effective_tail_seconds: f64,
    /// 实际尾长来源（`none` / `request.tailSeconds` / `request.*` / `project.exportEnd*`）。
    pub effective_tail_source: &'static str,
    /// REQ-04: 本次渲染生效的 SFZ 默认 `amp_veltrack`（默认 100.0）。
    pub sfz_default_amp_veltrack: f32,
    /// REQ-04: 工程是否显式配置了 `sfzDefaultAmpVeltrack`。
    pub sfz_default_veltrack_configured: bool,
    /// REQ-04: 应用了默认 `amp_veltrack` 的 SFZ region 总数。
    pub sfz_default_veltrack_applied_regions: usize,
    /// REQ-02 / REQ-12: 卷积混响 IR 来源、参数湿干比与实测湿干能量比。
    pub ir_sources: Vec<Value>,
    /// Dynamics gain-reduction meter readings from active ChannelStrip/Compressor nodes.
    pub dynamics_meters: Vec<Value>,
    /// REQ-13: 采样延迟设备模式回显（integer / fractional / cyclic）。
    pub sample_delay_devices: Vec<Value>,
    /// REQ-08：多轮母带响度/真峰值自动对齐回执（仅显式请求多轮对齐时出现）。
    pub master_alignment: Option<Value>,
    /// REQ-11：母带前级余量标定回执（固定 trim 或自动标定时出现）。
    pub headroom_calibration: Option<Value>,
    /// REQ-14：工程补偿/校声设备汇总与旁通状态。
    pub correction_devices: Option<Value>,
    /// REQ-09：工程内嵌采样计数。
    pub embedded_sample_count: usize,
}

impl core::fmt::Debug for RenderArtifact {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RenderArtifact")
            .field("path", &self.path)
            .field("container", &self.container)
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .field("frames", &self.frames)
            .field("blocks", &self.blocks)
            .field("header_bytes", &self.header_bytes)
            .field("payload_bytes", &self.payload_bytes)
            .field("file_bytes", &self.bytes.len())
            .field("sha256", &self.sha256)
            .field("unsupported", &self.unsupported)
            .field(
                "contributions",
                &self
                    .contributions
                    .as_ref()
                    .map_or("None".to_owned(), |rows| format!("{} rows", rows.len())),
            )
            .finish_non_exhaustive()
    }
}

/// 区间末端尾帧淡出的统一披露句（render_master 与 export_stems 共用，
/// 不得各写一份）。
pub(crate) const RANGE_TAIL_FADE_NOTE: &str = "区间末端尾帧淡出（防截断咔嗒）：applied 时最后 frames 帧按半余弦衰减到 0，                             该段与全程渲染同区间切片不同，逐字节相同声明不含淡出帧；                             按段拼接请预留重叠/交叉淡化。tailSeconds 变体或尾帧静音时 applied=false。";

/// `renderRange` 回执形状 + 结构化 `tailFade` 披露（render_master 与
/// export_stems 共用唯一拼装点，ISS-MYCC8V91-561CC1）。
#[must_use]
pub(crate) fn render_range_value_with_tail_fade(
    range: &RenderRange,
    tail_fade_frames: u64,
    sample_rate: u32,
) -> Value {
    let mut value = range.to_value();
    if let Value::Object(map) = &mut value {
        map.insert(
            "tailFade".to_owned(),
            serde_json::json!({
                "applied": tail_fade_frames > 0,
                "frames": tail_fade_frames,
                "seconds": tail_fade_frames as f64 / f64::from(sample_rate),
                "curve": "halfCosine",
                "note": RANGE_TAIL_FADE_NOTE,
            }),
        );
    }
    value
}

impl RenderArtifact {
    /// 容器种类的规范字符串。
    #[must_use]
    pub const fn container_name(&self) -> &'static str {
        self.container.as_str()
    }

    /// 实测数字（`dryRun` 预览与真调用响应共用的主体）。
    #[must_use]
    pub fn details(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert(
            "path".to_owned(),
            Value::from(self.path.display().to_string()),
        );
        map.insert("format".to_owned(), Value::from(self.request.format()));
        map.insert("container".to_owned(), Value::from(self.container_name()));
        map.insert("sampleRate".to_owned(), Value::from(self.sample_rate));
        map.insert("channels".to_owned(), Value::from(self.channels));
        map.insert("bitDepth".to_owned(), Value::from(self.bit_depth));
        map.insert("frames".to_owned(), Value::from(self.frames));
        map.insert(
            "durationSeconds".to_owned(),
            Value::from(self.frames as f64 / f64::from(self.sample_rate)),
        );
        map.insert("blocks".to_owned(), Value::from(self.blocks));
        map.insert("blockSize".to_owned(), Value::from(self.block_size));
        map.insert("bytes".to_owned(), Value::from(self.bytes.len()));
        map.insert("headerBytes".to_owned(), Value::from(self.header_bytes));
        map.insert("payloadBytes".to_owned(), Value::from(self.payload_bytes));
        map.insert("sha256".to_owned(), Value::from(self.sha256.clone()));
        map.insert(
            "dcOffsetLeft".to_owned(),
            Value::from((self.stereo_dc.dc_left * 1_000_000.0).round() / 1_000_000.0),
        );
        map.insert(
            "dcOffsetRight".to_owned(),
            Value::from((self.stereo_dc.dc_right * 1_000_000.0).round() / 1_000_000.0),
        );
        let dc_abs = self
            .stereo_dc
            .dc_left
            .abs()
            .max(self.stereo_dc.dc_right.abs());
        map.insert(
            "dcOffsetDb".to_owned(),
            Value::from((linear_to_db(dc_abs) * 1000.0).round() / 1000.0),
        );
        map.insert(
            "stereoCorrelation".to_owned(),
            self.stereo_dc.correlation.map_or(Value::Null, |corr| {
                Value::from((corr * 10000.0).round() / 10000.0)
            }),
        );
        map.insert(
            "monoSumPeakDb".to_owned(),
            Value::from((self.stereo_dc.mono_sum_peak_db * 1000.0).round() / 1000.0),
        );
        map.insert(
            "monoSumRmsDb".to_owned(),
            Value::from((self.stereo_dc.mono_sum_rms_db * 1000.0).round() / 1000.0),
        );
        map.insert(
            "soloTrackIds".to_owned(),
            Value::Array(
                self.solo_track_ids
                    .iter()
                    .cloned()
                    .map(Value::from)
                    .collect(),
            ),
        );
        map.insert(
            "soloClipIds".to_owned(),
            Value::Array(
                self.solo_clip_ids
                    .iter()
                    .cloned()
                    .map(Value::from)
                    .collect(),
            ),
        );
        map.insert(
            "masterDigest".to_owned(),
            Value::from(self.master_digest.clone()),
        );
        let adm_chunks = self.request.adm.chunk_names();
        map.insert(
            "admChunks".to_owned(),
            Value::Array(
                adm_chunks
                    .iter()
                    .map(|name| Value::from(*name))
                    .collect::<Vec<_>>(),
            ),
        );
        map.insert(
            "admNote".to_owned(),
            Value::from(if adm_chunks.is_empty() {
                "not-written: no ADM metadata supplied (axml/bxml/sxml/chna all absent)"
            } else {
                "written: ADM chunks present in BW64 order axml -> bxml -> sxml -> chna (see admChunks)"
            }),
        );
        map.insert(
            "longestPathFrames".to_owned(),
            Value::from(self.longest_path_frames),
        );
        let sample_rate_hz = self.sample_rate.max(1);
        let longest_path_ms =
            ((f64::from(self.longest_path_frames) * 1000.0 / f64::from(sample_rate_hz)) * 1000.0)
                .round()
                / 1000.0;
        map.insert(
            "latency".to_owned(),
            serde_json::json!({
                "longestPathFrames": self.longest_path_frames,
                "longestPathMs": longest_path_ms,
                "onsetTrimmedFrames": self.longest_path_frames,
                "compensated": true,
            }),
        );
        map.insert(
            "latencySource".to_owned(),
            Value::from("track_latencies (declared + derived DSP latency, onset compensated)"),
        );
        map.insert("nodeCount".to_owned(), Value::from(self.node_count));
        map.insert(
            "sourceNodes".to_owned(),
            Value::Array(
                self.source_nodes
                    .iter()
                    .map(|node| Value::from(node.to_canonical_string()))
                    .collect(),
            ),
        );
        map.insert(
            "emptySources".to_owned(),
            serde_json::json!({
                "count": self.empty_source_nodes.len(),
                "trackIds": self.empty_source_nodes
                    .iter()
                    .map(|node| node.to_canonical_string())
                    .collect::<Vec<_>>(),
                "why": "该轨既没有片段摆放也没有采样器, 确定输出 0; 不建源、不进 sources[]",
            }),
        );
        map.insert(
            "sources".to_owned(),
            Value::Array(self.sources.iter().map(SourceReport::to_value).collect()),
        );
        if let Some(rows) = &self.contributions {
            map.insert(
                "contributions".to_owned(),
                Value::Array(rows.iter().map(TrackContribution::to_value).collect()),
            );
            map.insert(
                "contributionsBasis".to_owned(),
                serde_json::json!({
                    "method": "对每条非 master 轨各渲染一次\"只静音该轨\", 与同一份基线逐样本比",
                    "metric": "两次母带样本逐样本差的 RMS / 峰值, 单位 dBFS (20·log10, 满量程 = 0 dBFS)",
                    "domain": "解码后的 24-bit PCM 负载",
                    "normalize": false,
                    "frames": self.frames,
                    "renders": 1 + rows.iter().filter(|row| !row.already_muted).count(),
                    "nullMeans": "逐样本差恒为 0（这条轨没有留下任何 24-bit 级变化）, \
                                  或渲染前这条轨已经是 mute",
                    "doesNotProve": "这条轨在音乐上该不该被听见",
                }),
            );
        }
        map.insert(
            "midiSource".to_owned(),
            serde_json::json!({
                "kind": "engine-instrument",
                "label": "yeban-engine SynthEngine（引擎音色）",
                "engineTimbre": true,
                "adr": "ADR-0011",
                "engine": "yeban_engine::synth::SynthEngine（HOLLOW 加法波表 + ADSR + 双振荡器）",
                "note": "MCP 的 MIDI 音符音源是 yeban-engine 的 SynthEngine，与界面/CLI 的\
                         `--export-wav` **同一个音色、同一条快照投影**（ADR-0011）；\
                         本工具⛔ 不再使用内置正弦振荡器。绑定了 SFZ 采样器的轨由采样器发声\
                         （与 CLI 的 `--sfz` 旁路同形），见 sources[].sampler。",
                "appliesTo": "sources[].kind == \"engine-instrument\"",
            }),
        );
        map.insert(
            "probability".to_owned(),
            serde_json::json!({
                "decision": "MidiNote::triggers(project.rng_seed)",
                "specId": "MODEL-AST-005",
                "adr": "ADR-0001 (ARCH-DET-001)",
                "notesSilenced": self.notes_silenced,
                "rngSeed": self.rng_seed,
            }),
        );
        map.insert(
            "ratchet".to_owned(),
            serde_json::json!({
                "grid": "step = max(1, duration_ticks / ratchet); pulse p = p * step",
                "specId": "MODEL-AST-005",
                "engineParity": "yeban-engine snapshot::project_schedules",
                "ruling": "engine-sound-notes.md: ratchet 整数除法, 余数不补",
                "minPerNote": RATCHET_MIN,
                "notesExpanded": self.notes_ratcheted,
                "pulses": self.ratchet_pulses,
                "maxPerNote": RATCHET_MAX,
            }),
        );
        map.insert(
            "audio".to_owned(),
            serde_json::json!({
                "wired": true,
                "clipsRendered": self.audio_clips,
                "clipsUnrendered": self.audio_clips_unrendered,
                "assetsReferenced": self.audio_assets.len(),
                "assets": self
                    .audio_assets
                    .iter()
                    .map(AudioAssetReport::to_value)
                    .collect::<Vec<_>>(),
                "supported": clip_math::SUPPORTED_ASSET_SUMMARY,
                "unsupported": clip_math::UNSUPPORTED_ASSET_SUMMARY,
                "resampler": {
                    "method": clip_math::RESAMPLER_SUMMARY,
                    "specId": "ARCH-DSP-002",
                    "adr": "ADR-0001 D26",
                },
                "bitExactness": {
                    "identityRate": "bit-exact (无滤波逐位透传)",
                    "resampled": "同架构逐位; 跨架构按 ADR-0001 D32 数值预算 (不承诺位级)",
                },
            }),
        );
        map.insert(
            "peak".to_owned(),
            serde_json::json!({
                "preMaster": self.pre_master_peak,
                "preMasterDb": json_f32(self.pre_master_peak_db),
                "before": self.peak_before,
                "after": self.peak_after,
                "target": NORMALIZE_TARGET,
                "unit": "full-scale (线性幅度; 1.0 = 0 dBFS, 不是 dB)",
                "semantics": "preMaster = 母带插入链前的浮点求和峰值; before/after = 归一化前/后的浮点母带峰值; 样本间过冲见 truePeakDbtp。",
                "domain": "抖动/量化前的浮点母带",
                "truePeakDbtp": json_f32(self.true_peak_dbtp),
                "truePeakOversampling": 16,
            }),
        );
        map.insert(
            "clippedSamples".to_owned(),
            Value::from(self.clipped_samples),
        );
        map.insert(
            "preMasterPeakDb".to_owned(),
            json_f32(self.pre_master_peak_db),
        );
        map.insert(
            "preMasterHeadroomDb".to_owned(),
            json_f32(self.pre_master_peak_db.map(|db| -db)),
        );
        map.insert("truePeakDbtp".to_owned(), json_f32(self.true_peak_dbtp));
        map.insert("headroomDb".to_owned(), json_f32(self.headroom_db));
        let mut normalize = serde_json::json!({
            "requested": self.request.normalize,
            "applied": self.normalize_applied,
            "target": NORMALIZE_TARGET,
            "domain": "抖动/量化之前的浮点母带",
            "note": self.normalize_note,
        });
        if self.request.normalize {
            normalize["truePeakCeilingDbtp"] = Value::from(NORMALIZE_TRUE_PEAK_CEILING_DBTP);
            normalize["truePeakTrimDb"] = json_f32(self.normalize_true_peak_trim_db);
        }
        map.insert("normalize".to_owned(), normalize);
        map.insert("loudness".to_owned(), self.loudness.to_value());
        map.insert("rms".to_owned(), self.rms.to_value());
        if let Some(range_value) = self.render_range_value() {
            map.insert("renderRange".to_owned(), range_value);
        }
        if let Some((section_id, section_name)) = &self.request.section {
            map.insert(
                "sectionId".to_owned(),
                Value::from(section_id.to_canonical_string()),
            );
            map.insert("sectionName".to_owned(), Value::from(section_name.clone()));
        }
        if let Some(pre_roll) = self.pre_roll_value() {
            map.insert("preRoll".to_owned(), pre_roll);
        }
        map.insert("atomic".to_owned(), Value::from(true));
        map.insert(
            "strategy".to_owned(),
            Value::from("同目录 .tmp-{ulid} + File::sync_all + rename (ARCH-SEC-004)"),
        );
        map.insert("dither".to_owned(), Value::from("TPDF (ARCH-FMT-001)"));
        map.insert(
            "bwf".to_owned(),
            serde_json::json!({
                "originator": "Yeban DAW",
                "originatorReference": self.originator_reference.clone(),
                "originationDate": self.origination_date.clone(),
                "originationTime": self.origination_time.clone(),
                "codingHistory": self.coding_history.clone(),
                "loudness": "unknown (bext v2)",
            }),
        );
        map.insert(
            "automation".to_owned(),
            self.automation
                .to_value_with_detail(self.request.automation_detail),
        );
        map.insert(
            "effectiveDurationSeconds".to_owned(),
            Value::from(self.effective_duration_seconds),
        );
        map.insert(
            "durationSource".to_owned(),
            Value::from(self.duration_source),
        );
        map.insert(
            "effectiveTailSeconds".to_owned(),
            Value::from(self.effective_tail_seconds),
        );
        map.insert(
            "effectiveTailSource".to_owned(),
            Value::from(self.effective_tail_source),
        );
        map.insert(
            "sfzDefaults".to_owned(),
            serde_json::json!({
                "defaultAmpVeltrack": self.sfz_default_amp_veltrack,
                "configured": self.sfz_default_veltrack_configured,
                "appliedRegions": self.sfz_default_veltrack_applied_regions,
            }),
        );
        if !self.ir_sources.is_empty() {
            map.insert(
                "irSources".to_owned(),
                Value::Array(self.ir_sources.clone()),
            );
        }
        // T-FIX-2020453：GR 摘要恒带（空数组 = 本次渲染无动态 insert
        // 读数，明说而不是缺席），有界展开超出部分计数披露。
        const MAX_DYNAMICS_METERS: usize = 64;
        let omitted = self
            .dynamics_meters
            .len()
            .saturating_sub(MAX_DYNAMICS_METERS);
        map.insert(
            "dynamicsMeters".to_owned(),
            Value::Array(
                self.dynamics_meters
                    .iter()
                    .take(MAX_DYNAMICS_METERS)
                    .cloned()
                    .collect(),
            ),
        );
        map.insert("dynamicsMetersOmitted".to_owned(), Value::from(omitted));
        if self.dynamics_meters.is_empty() {
            map.insert(
                "dynamicsMetersNote".to_owned(),
                Value::from(
                    "本次渲染没有动态处理器读数：工程里没有启用的压缩/门/限制器/齿音/多段 insert，                     或它们未被信号驱动到计入帧；装上动态 insert 后重新渲染即可在本字段读到每轨最大/平均增益衰减",
                ),
            );
        }
        if !self.sample_delay_devices.is_empty() {
            map.insert(
                "sampleDelayDevices".to_owned(),
                Value::Array(self.sample_delay_devices.clone()),
            );
        }
        if let Some(alignment) = &self.master_alignment {
            map.insert("masterAlignment".to_owned(), alignment.clone());
        }
        if let Some(headroom_cal) = &self.headroom_calibration {
            map.insert("headroomCalibration".to_owned(), headroom_cal.clone());
        }
        if let Some(corr) = &self.correction_devices {
            map.insert("correctionDevices".to_owned(), corr.clone());
        }
        // REQ-09: 统一分级诊断结构（notLoadedSamplesSample 截断到 <= 10 条）
        let mut not_loaded_total = 0usize;
        let mut not_loaded_sample: Vec<Value> = Vec::new();
        for src in &self.sources {
            if let Some(sampler) = &src.sampler {
                not_loaded_total += sampler.not_loaded_sample_paths.len();
                for path in &sampler.not_loaded_sample_paths {
                    if not_loaded_sample.len() < 10 {
                        not_loaded_sample.push(Value::String(path.clone()));
                    }
                }
            }
        }
        map.insert(
            "diagnostics".to_owned(),
            serde_json::json!({
                // T-FIX-2020821: ok must agree with the warnings list;
                // a render that discloses e.g. unreadable sampler samples
                // is not diagnostics-ok.
                "ok": self.warnings.is_empty(),
                "errors": [],
                "warnings": self.warnings,
                "info": {
                    "notLoadedSampleCount": not_loaded_total,
                    "notLoadedSamplesSample": not_loaded_sample,
                    "embeddedSampleCount": self.embedded_sample_count,
                },
            }),
        );
        map.insert(
            "frozenTracks".to_owned(),
            Value::Array(self.frozen_tracks.clone()),
        );
        map.insert(
            "frozenTrackCount".to_owned(),
            Value::from(self.frozen_tracks.len() as u64),
        );
        map.insert(
            "frozenBakes".to_owned(),
            Value::Array(self.frozen_bakes.clone()),
        );
        map.insert("warnings".to_owned(), Value::Array(self.warnings.clone()));
        map.insert(
            "summary".to_owned(),
            serde_json::json!({
                "clippedSamples": self.clipped_samples,
                "truePeakDbtp": json_f32(self.true_peak_dbtp),
                "headroomDb": json_f32(self.headroom_db),
                "warnings": self.warnings.iter()
                    .filter_map(|warning| warning.get("code").and_then(Value::as_str))
                    .collect::<Vec<_>>(),
            }),
        );
        if !self.plugins_executed.is_empty() || !self.plugins_not_executed.is_empty() {
            map.insert(
                "pluginsExecuted".to_owned(),
                Value::Array(
                    self.plugins_executed
                        .iter()
                        .cloned()
                        .map(Value::from)
                        .collect(),
                ),
            );
            map.insert(
                "pluginsNotExecuted".to_owned(),
                Value::Array(
                    self.plugins_not_executed
                        .iter()
                        .cloned()
                        .map(Value::from)
                        .collect(),
                ),
            );
        }
        map.insert(
            "unsupported".to_owned(),
            Value::Array(
                self.unsupported
                    .iter()
                    .map(|key| Value::from(*key))
                    .collect(),
            ),
        );
        map.insert(
            "unsupportedCounts".to_owned(),
            Value::Object(
                self.unsupported_counts
                    .iter()
                    .map(|(key, count)| ((*key).to_owned(), Value::from(*count)))
                    .collect(),
            ),
        );
        map.insert(
            "sidechainEdgesSummedAsOrdinaryAudio".to_owned(),
            Value::from(self.sidechain_edges_summed_as_ordinary_audio),
        );
        map.insert(
            "sidechainEdgesInRoutingGraph".to_owned(),
            Value::from(self.sidechain_edges_in_routing_graph),
        );
        map.insert(
            "sidechainEdgesDeclaredWithoutKeyInput".to_owned(),
            Value::from(self.sidechain_edges_declared_without_key_input),
        );
        map.insert(
            "sidechainLaneEdgesEvaluated".to_owned(),
            Value::from(self.sidechain_lane_edges_evaluated),
        );
        map.insert(
            "laneChainsDeclared".to_owned(),
            Value::from(self.lane_chains_declared),
        );
        map.insert(
            "laneChainsUnapplied".to_owned(),
            Value::from(self.lane_chains_unapplied),
        );
        map.insert(
            "projectDigest".to_owned(),
            Value::from(self.project_digest.clone()),
        );
        map.insert(
            "renderedAtUnixMs".to_owned(),
            Value::from(self.rendered_at_unix_ms),
        );
        map
    }

    /// `dryRun` 预览：同一批实测数字 + `wouldWrite`（**不落盘**）。
    #[must_use]
    pub fn preview(&self) -> Value {
        let mut map = self.details();
        map.insert("renderer".to_owned(), Value::from("yeban-render"));
        map.insert("wired".to_owned(), Value::from(true));
        map.insert("writesFile".to_owned(), Value::from(true));
        map.insert("request".to_owned(), self.request.to_value());
        map.insert(
            "wouldWrite".to_owned(),
            serde_json::json!({
                "path": self.path.display().to_string(),
                "format": self.request.format(),
                "container": self.container_name(),
                "frames": self.frames,
                "bytes": self.bytes.len(),
                "sha256": self.sha256.clone(),
            }),
        );
        Value::Object(map)
    }

    /// 真调用响应的 `data`。
    #[must_use]
    pub fn response_data(&self) -> Value {
        let mut map = self.details();
        map.insert("rendered".to_owned(), Value::from(true));
        map.insert("request".to_owned(), self.request.to_value());
        Value::Object(map)
    }

    /// `preRollSeconds` 的实际处置披露：区间渲染或显式给了该参数时恒带。
    /// 预滚只是区间起点前的内部预热，样本不落盘、不增加输出帧数；回执必须
    /// 明说实际预滚帧数，不得只回显请求值让调用方误以为输出带前置静音。
    fn pre_roll_value(&self) -> Option<Value> {
        if self.render_range.is_none() && self.request.pre_roll_seconds_bits.is_none() {
            return None;
        }
        let requested = self.request.pre_roll_seconds_bits.map(f64::from_bits);
        let applied_frames = self.render_range.map_or(0, |range| {
            yeban_model::render_range::pre_roll_frames(
                range.start_frame,
                self.sample_rate,
                requested,
            )
            .min(range.start_frame)
        });
        Some(serde_json::json!({
            "mode": "internalWarmUpDiscarded",
            "requestedSeconds": requested,
            "effectiveSeconds": requested
                .unwrap_or(yeban_model::render_range::DEFAULT_PRE_ROLL_SECONDS),
            "appliedFrames": applied_frames,
            "outputFramesAdded": 0,
            "note": "preRollSeconds 只在区间起点前内部预热有状态效果器，预滚样本不写入输出、不增加输出帧数或时长，输出首帧即区间起点（不是前置静音）；appliedFrames 为本次实际预滚帧数（钳到起点帧），全程渲染、起点为 0 或 preRollSeconds=0 时为 0",
        }))
    }

    /// `renderRange` 回执形状 + 末端尾帧淡出披露（ISS-MY9ZCSCW-F5E61E）：
    /// 区间末端施加的 ~5ms 半余弦 fade 逐帧改变样本，与全程切片在
    /// 淡出帧内不同，必须明示帧数/秒数，拼接用户据此重叠处理。
    #[must_use]
    pub fn render_range_value(&self) -> Option<Value> {
        let range = self.render_range.as_ref()?;
        Some(render_range_value_with_tail_fade(
            range,
            self.tail_fade_frames,
            self.sample_rate,
        ))
    }

    /// 批量 `outputs[]` 的逐项成功回执（只带关键字段 + 非阻断 warnings/renderRange，
    /// 不带 sources/audio/automation 等逐轨全量，避免 N 项回包膨胀）。
    #[must_use]
    pub fn batch_entry(&self, spec: &RenderOutputSpec, index: usize, duration_ms: f64) -> Value {
        let mut entry = serde_json::json!({
            "index": index,
            "path": spec.path.display().to_string(),
            "startTick": spec.start_tick,
            "endTick": spec.end_tick,
            "success": true,
            "rendered": true,
            "fileWritten": true,
            "format": self.request.format(),
            "container": self.container_name(),
            "sampleRate": self.sample_rate,
            "channels": self.channels,
            "bitDepth": self.bit_depth,
            "frames": self.frames,
            "durationSeconds": self.frames as f64 / f64::from(self.sample_rate),
            "bytes": self.bytes.len(),
            "durationMs": duration_ms,
            "sha256": self.sha256.clone(),
            "masterDigest": self.master_digest.clone(),
            "warnings": Value::Array(self.warnings.clone()),
        });
        if let Some(range_value) = self.render_range_value() {
            entry["renderRange"] = range_value;
        }
        if let Some(pre_roll) = self.pre_roll_value() {
            entry["preRoll"] = pre_roll;
        }
        entry
    }
}

/// 待挂接的轨源：轨节点＋轨源＋宿主效果器实例（按设备表顺序；空 = 本轨无宿主
type PendingSource = (EntityId, TrackSource, Vec<Box<dyn PluginInstance>>);
/// 轨源装配产物：轨源＋宿主效果器实例（按设备表顺序）＋收据。
type SourceAssembly = (
    TrackSource,
    Vec<Box<dyn PluginInstance>>,
    SourceReport,
    usize,
);

/// ⭐ 把请求的 tick 区间解析成帧区间，并对着**本次全程渲染**的帧数验界。
/// 解析/验界唯一实现是 [`yeban_model::render_range::resolve_render_range`]；
/// 这里只把错误映射成 MCP `Fault`，并执行单次渲染帧上限对**请求区间**
/// （钳位前）的校验：`render_master` / `render_master_start` /
/// `export_stems`（含各自 dryRun）都经此一处，请求区间换算帧数超过
/// [`MAX_RENDER_FRAMES`] 时响亮拒绝、不落盘，不得先钳位到内容末端再
/// 按钳位后帧数放行（ISS-MYAIGAPR-8FEA79）。上限内的区间终点越过
/// 内容末端仍按原语义钳位并 warning。
pub(crate) fn resolve_render_range(
    request: &RenderRequest,
    tempo: &yeban_model::time_math::TempoMap,
    sample_rate: u32,
    full_frames: u64,
) -> Result<Option<RenderRange>, Fault> {
    if !request.has_render_range() {
        return Ok(None);
    }
    match yeban_model::render_range::resolve_render_range(
        request.start_tick,
        request.end_tick,
        tempo,
        sample_rate,
        full_frames,
        request.frames.is_some(),
    ) {
        Ok(range) => match range {
            Some(range)
                if range.requested_end_frame.saturating_sub(range.start_frame)
                    > MAX_RENDER_FRAMES =>
            {
                let requested_frames = range.requested_end_frame.saturating_sub(range.start_frame);
                Err(render_failed(
                    if range.requested_end_frame_saturated {
                        format!(
                            "请求的渲染区间终点 tick 换算帧数溢出 u64（requestedEndFrame={} 为饱和下界，真值更大），\
                             远超单次上限 {MAX_RENDER_FRAMES} 帧 (1 小时 @ 48 kHz)；区间超限不钳位到内容末端放行，\
                             请缩短 startTick/endTick 区间后重试",
                            range.requested_end_frame
                        )
                    } else {
                        format!(
                            "请求的渲染区间换算为 {requested_frames} 帧，超出单次上限 \
                             {MAX_RENDER_FRAMES} 帧 (1 小时 @ 48 kHz)；区间超限不钳位到内容末端放行，\
                             请缩短 startTick/endTick 区间后重试"
                        )
                    },
                    serde_json::json!({
                        "reason": "tickRangeExceedsFrameCap",
                        "startTick": range.start_tick,
                        "endTick": range.end_tick,
                        "startFrame": range.start_frame,
                        "requestedEndFrame": range.requested_end_frame,
                        "requestedFrames": requested_frames,
                        "frames": requested_frames,
                        "baseFrames": requested_frames,
                        "tailFrames": 0,
                        "maxFrames": MAX_RENDER_FRAMES,
                        "fullFrames": range.full_frames,
                        "clampedFrames": range.clamped_frames(),
                        "requestedEndFrameSaturated": range.requested_end_frame_saturated,
                        "requestedFramesAtLeast": range.requested_end_frame_saturated,
                        "clampedFramesAtLeast": range.requested_end_frame_saturated,
                        "stateChanged": false,
                        "hint": "上限按请求区间换算帧数计（钳位前），与显式 frames/durationSeconds 同口径；把 endTick 改到使区间帧数不超过 maxFrames 后重试",
                    }),
                ))
            }
            range => Ok(range),
        },
        Err(yeban_model::render_range::RenderRangeError::TickOrder {
            start_tick,
            end_tick,
        }) => Err(fault_json!(invalid_param, format!(
                    "`startTick` = {start_tick} 必须小于 `endTick` = {end_tick} (区间是左闭右开的 [startTick, endTick))"
                ), "field": "startTick", "reason": "invalidRenderRange",
                   "startTick": start_tick, "endTick": end_tick)),
        Err(yeban_model::render_range::RenderRangeError::FrameOrder {
            start_frame,
            end_frame,
        }) => Err(fault_json!(invalid_param, format!(
                    "渲染区间起点帧 {start_frame} 必须小于终点帧 {end_frame} (区间是左闭右开的 [startFrame, endFrame))"
                ), "field": "startTick", "reason": "invalidRenderRange",
                   "startFrame": start_frame, "endFrame": end_frame)),
        Err(yeban_model::render_range::RenderRangeError::ExplicitFramesOverrun {
            start_tick,
            end_tick,
            start_frame,
            requested_end_frame,
            full_frames,
        }) => Err(render_failed(
            format!(
                "frames 显式定长 {full_frames} 帧与渲染区间终点帧 {requested_end_frame} 冲突: 区间终点越过显式长度, 请只给其一或把 endTick 改到显式长度以内"
            ),
            serde_json::json!({
                "startTick": start_tick,
                "endTick": end_tick,
                "startFrame": start_frame,
                "requestedEndFrame": requested_end_frame,
                "fullFrames": full_frames,
            }),
        )),
        Err(yeban_model::render_range::RenderRangeError::Empty {
            start_tick,
            end_tick,
            start_frame,
            requested_end_frame,
            end_frame,
            full_frames,
        }) => {
            let start_label =
                start_tick.map_or_else(|| "缺省(0)".to_owned(), |tick| tick.to_string());
            let end_label =
                end_tick.map_or_else(|| "缺省(全程末端)".to_owned(), |tick| tick.to_string());
            Err(render_failed(
                format!(
                    "渲染区间 [startTick = {start_label}, endTick = {end_label}) 换算为帧区间 \
                     [{start_frame}, {requested_end_frame}), 起点已越过本次全程渲染的 {full_frames} 帧末端 (或换算后为空; 终点越界本可钳位, 起点越界无内容可渲)"
                ),
                serde_json::json!({
                    "startTick": start_tick,
                    "endTick": end_tick,
                    "startFrame": start_frame,
                    "endFrame": end_frame,
                    "requestedEndFrame": requested_end_frame,
                    "fullFrames": full_frames,
                }),
            ))
        }
    }
}

/// 解析渲染区间并按**实际输出帧数**执行单次渲染上限（`plan_basis` 与 `build` 共用唯一口径）：
/// 有 `startTick`/`endTick` 时按区间帧数 + tail 计，无区间时按本次全长帧数 + tail 计；
/// 工程远端 placement 拉长的整曲末端不再误伤小间区渲染。
fn resolve_render_budget(
    request: &RenderRequest,
    tempo: &yeban_model::time_math::TempoMap,
    sample_rate: u32,
    full_frames: u64,
    tail_frames: u64,
) -> Result<(u64, Option<RenderRange>), Fault> {
    let render_range = resolve_render_range(request, tempo, sample_rate, full_frames)?;
    let base_frames = render_range.map_or(full_frames, |range| range.frames());
    frame_ceiling(base_frames, tail_frames)?;
    Ok((base_frames, render_range))
}

/// 请求区间终点越过内容末端、已钳位时的非阻断预警（`data.warnings[]`）：
/// 明示原区间与钳位后区间及钳位量，钳位不得静默。
fn render_range_clamp_warning(range: RenderRange) -> Option<Value> {
    range.clamp_warning_value()
}

/// 显式 `threads` 超上限被钳位时的非阻断预警（同步/异步/预览同一拼装点）：
/// 同时披露调用方原始请求值与实际生效值，不得原样回显不可能达到的线程数。
pub(crate) fn threads_clamped_warning(request: &RenderRequest) -> Option<Value> {
    let requested = request.threads_requested?;
    let effective = request.threads?;
    if requested <= effective as u64 {
        return None;
    }
    Some(serde_json::json!({
        "code": "threadsClamped",
        "severity": "warning",
        "blocking": false,
        "field": "threads",
        "requestedThreads": requested,
        "effectiveThreads": effective,
        "maxThreads": MAX_RENDER_THREADS,
        "hint": format!(
            "`threads` = {requested} 超过单次渲染线程上限 {MAX_RENDER_THREADS}，已钳位为 {effective}；实际并行线程数还受可用并行度与并行轨宽上限约束。"
        ),
    }))
}

/// 把一条非阻断 warning 并入回执顶层 `warnings[]`（缺失则创建）。
pub(crate) fn append_render_warning(data: &mut Value, warning: Value) {
    let Value::Object(map) = data else { return };
    let warnings = map
        .entry("warnings".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Value::Array(warnings) = warnings {
        warnings.push(warning);
    }
}

/// 从工程构造一份**已编码**的母带产物（只读、不落盘）。
pub fn build(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &RenderRequest,
    now_ms: u64,
    assets: &dyn AssetStore,
) -> Result<RenderArtifact, Fault> {
    build_cancellable(project, project_path, request, now_ms, assets, None)
}

/// 与 [`build`] 相同，但渲染执行期间按块检查取消令牌（T-FIX-2016184：
/// 分轨导出的单条渲染本身可长达数十秒，令牌只在分轨之间检查时，取消收尾
/// 要等整条渲完）。置位时返回 [`Fault::render_cancelled`]，输出不完整，
/// ⛔ 不得落盘。
pub fn build_cancellable(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &RenderRequest,
    now_ms: u64,
    assets: &dyn AssetStore,
    cancel: Option<&AtomicBool>,
) -> Result<RenderArtifact, Fault> {
    build_cancellable_with_progress(project, project_path, request, now_ms, assets, cancel, None)
}

/// 与 [`build_cancellable`] 相同，另把逐块渲染帧数上报给调用方
/// （T-FIX-2016751：分轨导出需要轨内百分比，不再只在整条轨完成时刷新）。
fn summarize_correction_devices(project: &YebanProjectV1, disabled: bool) -> Option<Value> {
    let mut devices = Vec::new();
    for track in project.tracks.values() {
        for dev in &track.devices {
            if project.is_correction_device(dev.id, &dev.name) {
                let mut max_boost = 0.0_f32;
                let mut max_cut = 0.0_f32;
                for p in &dev.params {
                    let n = p.name.to_ascii_lowercase();
                    if n.contains("gain") || n.ends_with("_db") {
                        if p.value > max_boost {
                            max_boost = p.value;
                        }
                        if p.value < max_cut {
                            max_cut = p.value;
                        }
                    }
                }
                let match_source = project
                    .correction_device_match_source(dev.id, &dev.name)
                    .unwrap_or("nameHeuristic");
                devices.push(serde_json::json!({
                    "trackId": track.id.to_canonical_string(),
                    "trackName": track.name,
                    "deviceId": dev.id.to_canonical_string(),
                    "name": dev.name,
                    "bypassed": dev.bypassed || disabled,
                    "matchedBy": match_source,
                    "maxBoostDb": (max_boost * 100.0).round() / 100.0,
                    "maxCutDb": (max_cut * 100.0).round() / 100.0,
                }));
            }
        }
    }
    if devices.is_empty() && !disabled {
        return None;
    }
    Some(serde_json::json!({
        "count": devices.len(),
        "disabled": disabled,
        "devices": devices,
    }))
}

/// 离线渲染用的**静态宏映射投影**（与实时快照 `compute_macro_overrides` 同公式）：
/// 把每个宏的当前 `value` 沿 `mappings` 级联到叶子目标（音量/声相/发送增益/设备参数），
/// 返回调整后的工程副本；工程没有任何非零宏映射时返回 `None`（零开销不改动）。
fn static_macro_adjusted_project(project: &YebanProjectV1) -> Option<YebanProjectV1> {
    let active = project.tracks.values().any(|track| {
        track.macros.iter().any(|m| {
            m.value.is_finite()
                && m.value != 0.0
                && m.mappings
                    .iter()
                    .any(|mapping| mapping.depth.is_finite() && mapping.depth != 0.0)
        })
    });
    if !active {
        return None;
    }
    let mut automated_macros: std::collections::BTreeSet<(yeban_model::EntityId, usize)> =
        std::collections::BTreeSet::new();
    for track in project.tracks.values() {
        for (target, lane) in &track.automation_lanes {
            if lane.read_enabled
                && !lane.points.is_empty()
                && let yeban_model::AutomationTarget::Macro {
                    track_id,
                    macro_index,
                } = *target
            {
                automated_macros.insert((track_id, macro_index));
            }
        }
    }
    let mut macro_values: std::collections::BTreeMap<(yeban_model::EntityId, usize), f32> =
        std::collections::BTreeMap::new();
    for (&track_id, track) in &project.tracks {
        for (idx, m) in track.macros.iter().enumerate() {
            if m.value.is_finite() && !automated_macros.contains(&(track_id, idx)) {
                macro_values.insert((track_id, idx), m.value);
            }
        }
    }
    for _pass in 0..8 {
        let mut changed = false;
        let mut next_values = macro_values.clone();
        for (&src_track, track) in &project.tracks {
            for (src_idx, m) in track.macros.iter().enumerate() {
                let src_val = macro_values
                    .get(&(src_track, src_idx))
                    .copied()
                    .unwrap_or(0.0);
                if src_val == 0.0 || !src_val.is_finite() {
                    continue;
                }
                for mapping in &m.mappings {
                    if !mapping.depth.is_finite() || mapping.depth == 0.0 {
                        continue;
                    }
                    if let yeban_model::AutomationTarget::Macro {
                        track_id: dst_track,
                        macro_index: dst_idx,
                    } = mapping.target
                    {
                        if (dst_track, dst_idx) == (src_track, src_idx) {
                            continue;
                        }
                        if let Some(base) = project
                            .tracks
                            .get(&dst_track)
                            .and_then(|t| t.macros.get(dst_idx))
                            .map(|dm| dm.value)
                        {
                            let updated = (base + src_val * mapping.depth).clamp(0.0, 1.0);
                            let cur = next_values
                                .get(&(dst_track, dst_idx))
                                .copied()
                                .unwrap_or(base);
                            if (updated - cur).abs() > 1e-6 {
                                next_values.insert((dst_track, dst_idx), updated);
                                changed = true;
                            }
                        }
                    }
                }
            }
        }
        macro_values = next_values;
        if !changed {
            break;
        }
    }
    let clamp_gain = |value: f32| value.clamp(-96.0, 12.0);
    let mut adjusted: Option<YebanProjectV1> = None;
    for (&src_track, track) in &project.tracks {
        for (src_idx, m) in track.macros.iter().enumerate() {
            if automated_macros.contains(&(src_track, src_idx)) {
                continue;
            }
            let val = macro_values
                .get(&(src_track, src_idx))
                .copied()
                .unwrap_or(0.0);
            if val == 0.0 || !val.is_finite() {
                continue;
            }
            for mapping in &m.mappings {
                if !mapping.depth.is_finite() || mapping.depth == 0.0 {
                    continue;
                }
                let delta = val * mapping.depth;
                if !delta.is_finite() {
                    continue;
                }
                let project = adjusted.get_or_insert_with(|| project.clone());
                match mapping.target {
                    yeban_model::AutomationTarget::TrackVolume { track_id } => {
                        if let Some(t) = project.tracks.get_mut(&track_id) {
                            t.volume_db = clamp_gain(t.volume_db + delta);
                        }
                    }
                    yeban_model::AutomationTarget::TrackPan { track_id } => {
                        if let Some(t) = project.tracks.get_mut(&track_id) {
                            t.pan = (t.pan + delta).clamp(-1.0, 1.0);
                        }
                    }
                    yeban_model::AutomationTarget::SendGain { edge_id, .. } => {
                        if let Some(edge) = project.routing_graph.edges.get_mut(&edge_id) {
                            let current = edge.gain_db.unwrap_or(0.0);
                            edge.gain_db = Some(clamp_gain(current + delta));
                        }
                    }
                    yeban_model::AutomationTarget::DeviceParam {
                        track_id,
                        slot_index,
                        param_index,
                    } => {
                        if let Some(param) = project
                            .tracks
                            .get_mut(&track_id)
                            .and_then(|t| t.devices.get_mut(slot_index))
                            .and_then(|d| d.params.get_mut(param_index))
                        {
                            let mut updated = param.value + delta;
                            if updated.is_finite() {
                                let domain = crate::effect_params::recognise(&param.name)
                                    .map(|(_, s)| (s.min as f32, s.max as f32))
                                    .or_else(|| {
                                        super::notes::builtin_instrument_param_range(&param.name)
                                            .map(|(min, max, _)| (min as f32, max as f32))
                                    });
                                if let Some((min, max)) = domain {
                                    updated = updated.clamp(min, max);
                                }
                                param.value = updated;
                            }
                        }
                    }
                    yeban_model::AutomationTarget::MidiCc { .. }
                    | yeban_model::AutomationTarget::Macro { .. } => {}
                }
            }
        }
    }
    adjusted
}

/// `build()` 与 `plan_basis()` 共用的导出时长解析结果。
#[derive(Debug)]
struct ResolvedExportDuration {
    frames: u64,
    duration_source: &'static str,
    apply_tail_fade: bool,
    warning: Option<Value>,
}

/// `exportEnd` / `tailSeconds` / 自动尾长的**唯一**时长解析入口（REQ-03）。
/// `marker` 模式按 [`YebanProjectV1::export_end_marker_tick`] 同时匹配播放标记与曲式段落，
/// 找不到才回退到最后音符并响亮给出 `exportEndMarkerNotFound`。
fn resolve_export_duration(
    project: &YebanProjectV1,
    request: &RenderRequest,
    natural_last_note_frames: u64,
    sample_rate: u32,
    tempo: &yeban_model::time_math::TempoMap,
) -> ResolvedExportDuration {
    if let Some(explicit_frames) = request.frames {
        let source = if request.duration_seconds_bits.is_some() {
            "request.durationSeconds"
        } else {
            "request.frames"
        };
        let truncated = natural_last_note_frames > 0 && explicit_frames < natural_last_note_frames;
        return ResolvedExportDuration {
            frames: explicit_frames,
            duration_source: source,
            apply_tail_fade: truncated,
            warning: None,
        };
    }
    if let Some(cfg) = project.export_end_config() {
        let pad_frames = (cfg.end_padding_seconds.unwrap_or(0.0).max(0.0) * f64::from(sample_rate))
            .round() as u64;
        let mut resolved = match cfg.end_mode {
            yeban_model::ExportEndMode::FixedDuration => {
                if let Some(secs) = cfg
                    .end_duration_seconds
                    .filter(|s| s.is_finite() && *s > 0.0)
                {
                    // T-FIX-2020897: 写入侧已拒绝不足 1 帧的值; 旧工程里已持久化
                    // 的极小值 (或工程采样率下合法、渲染采样率下不足 1 帧) 在此
                    // 取整为最小 1 帧时必须披露, 不得静默 success。
                    // T-FIX-2021059: endPaddingSeconds 在三档同义——fixedDuration
                    // 的有效时长 = endDurationSeconds + endPaddingSeconds, 与
                    // lastNote/marker 一样叠加 pad_frames; 叠加后超单次上限由
                    // resolve_render_budget 的 frame_ceiling 响亮拒绝, 不得因
                    // 本档忽略 padding 而绕过上限。
                    let derived_frames = (secs * f64::from(sample_rate)).round();
                    let frames = (derived_frames as u64).max(1).saturating_add(pad_frames);
                    ResolvedExportDuration {
                        frames,
                        duration_source: "project.exportEnd.fixedDuration",
                        apply_tail_fade: true,
                        warning: (derived_frames < 1.0).then(|| {
                            serde_json::json!({
                                "code": "exportEndFixedDurationMinFrame",
                                "message": "工程配置的 exportEnd.endDurationSeconds 按渲染采样率换算不足 1 帧，已按最小 1 帧加 endPaddingSeconds 填充渲染",
                                "endDurationSeconds": secs,
                                "endPaddingSeconds": cfg.end_padding_seconds,
                                "sampleRate": sample_rate,
                                "frames": frames,
                            })
                        }),
                    }
                } else {
                    ResolvedExportDuration {
                        frames: natural_last_note_frames.saturating_add(pad_frames),
                        duration_source: "project.exportEnd.lastNote",
                        apply_tail_fade: true,
                        warning: None,
                    }
                }
            }
            yeban_model::ExportEndMode::Marker => {
                let marker_tick = cfg
                    .end_marker_name
                    .as_deref()
                    .and_then(|name| project.export_end_marker_tick(name));
                if let Some(tick) = marker_tick {
                    ResolvedExportDuration {
                        frames: math::frames_at_tick(tick, PPQ, tempo, sample_rate)
                            .saturating_add(pad_frames)
                            .max(1),
                        duration_source: "project.exportEnd.marker",
                        apply_tail_fade: true,
                        warning: None,
                    }
                } else {
                    ResolvedExportDuration {
                        frames: natural_last_note_frames.saturating_add(pad_frames),
                        duration_source: "project.exportEnd.lastNote",
                        apply_tail_fade: true,
                        warning: Some(serde_json::json!({
                            "code": "exportEndMarkerNotFound",
                            "message": "工程配置的 exportEnd 标记未找到，已回退为最后音符终点",
                            "endMarkerName": cfg.end_marker_name,
                        })),
                    }
                }
            }
            yeban_model::ExportEndMode::LastNote => ResolvedExportDuration {
                frames: natural_last_note_frames.saturating_add(pad_frames),
                duration_source: "project.exportEnd.lastNote",
                apply_tail_fade: true,
                warning: None,
            },
        };
        // T-FIX-2020754: exportEnd cutting content short must warn on every
        // surface sharing this resolver (render_master / export_stems /
        // dryRun preview), never silently truncate. An existing fallback /
        // min-frame warning already names the anomaly and wins.
        if resolved.warning.is_none()
            && natural_last_note_frames > 0
            && resolved.frames < natural_last_note_frames
        {
            resolved.warning = Some(serde_json::json!({
                "code": "exportEndTruncated",
                "message": "工程配置的 exportEnd 终点早于内容末端，导出已被截断",
                "frames": resolved.frames,
                "naturalFrames": natural_last_note_frames,
                "truncatedFrames": natural_last_note_frames - resolved.frames,
                "durationSource": resolved.duration_source,
                "sampleRate": sample_rate,
            }));
        }
        return resolved;
    }
    ResolvedExportDuration {
        frames: natural_last_note_frames,
        duration_source: "auto.lastNote",
        apply_tail_fade: true,
        warning: None,
    }
}

/// Lightweight dry-plan output matching `build()`'s exact `frames` and `source_nodes`
/// without decoding SFZ/audio assets or rendering/discarding PCM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderBasisPlan {
    /// Total planned output frames (range length when `startTick`/`endTick` is given;
    /// includes `export_end_config` / explicit `tail_seconds`; no implicit tail).
    pub frames: u64,
    /// Non-empty source node IDs in deterministic ascending/plan order.
    pub source_nodes: Vec<EntityId>,
    /// T-FIX-2020754: duration source (request.range for range renders,
    /// else the resolve_export_duration source), matching build().
    pub duration_source: &'static str,
    /// T-FIX-2020754: exportEnd truncation/fallback warning, if any.
    pub export_end_warning: Option<Value>,
    /// ISS-MYAVAIAE-5B7D67: range clamp warning when `endTick` exceeds content end.
    pub range_clamp_warning: Option<Value>,
}

/// Compute `frames` and `source_nodes` without synthesizing audio (50×–1,000× faster than `build()`).
pub fn plan_basis(
    project: &YebanProjectV1,
    request: &RenderRequest,
) -> Result<RenderBasisPlan, Fault> {
    let macro_adjusted = static_macro_adjusted_project(project);
    let base_project = macro_adjusted.as_ref().unwrap_or(project);
    let owned_project;
    let project: &YebanProjectV1 = if request.disable_corrections {
        let mut cloned = base_project.clone();
        for track in cloned.tracks.values_mut() {
            for dev in &mut track.devices {
                if base_project.is_correction_device(dev.id, &dev.name) {
                    dev.bypassed = true;
                }
            }
        }
        owned_project = cloned;
        &owned_project
    } else {
        base_project
    };
    let sample_rate = request.sample_rate.hz();
    let probe = probe_subgraph(project, sample_rate)
        .map_err(|error| render_error("render plan probe compilation", &error))?;
    let all_source_nodes = probe.source_nodes;
    let source_nodes: Vec<EntityId> = all_source_nodes
        .iter()
        .copied()
        .filter(|node| {
            *node == project.master_bus_track_id
                || project
                    .tracks
                    .get(node)
                    .is_none_or(|track| track_has_audible_content(project, track))
        })
        .collect();
    let end_tick = all_source_nodes
        .iter()
        .filter_map(|node| project.tracks.get(node))
        .filter_map(|track| audible_end_tick(project, track))
        .max()
        .unwrap_or(0);
    let any_clip_solo = project.any_clip_solo();
    let max_clip_offset = all_source_nodes
        .iter()
        .filter_map(|node| project.tracks.get(node))
        .flat_map(|track| track.clips.values())
        .filter(|placement| YebanProjectV1::placement_is_audible_with(placement, any_clip_solo))
        .map(|placement| placement.offset_samples.unwrap_or(0))
        .max()
        .unwrap_or(0)
        .max(0);
    let tempo = project.tempo();
    let natural_last_note_frames = math::frames_at_tick(end_tick, PPQ, &tempo, sample_rate)
        .saturating_add(u64::try_from(max_clip_offset).unwrap_or(0));
    let resolved_duration = resolve_export_duration(
        project,
        request,
        natural_last_note_frames,
        sample_rate,
        &tempo,
    );
    let frames = resolved_duration.frames;
    if frames == 0 {
        return Err(render_failed(
            "工程里没有可渲染的内容 (0 帧)",
            serde_json::json!({
                "endTick": end_tick,
                "sourceNodes": source_nodes
                    .iter()
                    .map(|node| node.to_canonical_string())
                    .collect::<Vec<_>>(),
                "hint": "需要至少一个未静音的 MIDI 音符或可渲染的音频片段摆放",
            }),
        ));
    }
    let extra_tail = tail_frames_for(request.tail_seconds_bits, sample_rate);
    // 与 build() 共用同一份 resolve_render_range + 帧上限口径：async start 调 plan_basis
    // 时即可在提交点拒绝越界区间/超限输出，且小间区不被远端 placement 的整曲末端误伤。
    let (base_frames, render_range) =
        resolve_render_budget(request, &tempo, sample_rate, frames, extra_tail)?;
    let range_clamp_warning = render_range.and_then(render_range_clamp_warning);
    Ok(RenderBasisPlan {
        frames: base_frames.saturating_add(extra_tail),
        source_nodes,
        duration_source: if render_range.is_some() {
            "request.range"
        } else {
            resolved_duration.duration_source
        },
        export_end_warning: if render_range.is_some() {
            None
        } else {
            resolved_duration.warning
        },
        range_clamp_warning,
    })
}

thread_local! {
    /// 本次渲染的冻结烘焙 PCM（轨 → 交错立体声），主渲染装配轨源时消费。
    static FROZEN_BAKE_PCM: std::cell::RefCell<Option<BTreeMap<EntityId, Arc<[f32]>>>> =
        const { std::cell::RefCell::new(None) };
    /// 烘焙隔离渲染进行中（防递归烘焙）。
    static FROZEN_BAKE_IN_PROGRESS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// 烘焙工程里全部冻结轨（除主总线）：逐轨隔离克隆渲染成 PCM。
/// 返回（PCM 表， 回执披露， 失败警告）；单轨失败不阻断整渲染，
/// 但以 `frozenBakeFailed` 警告响亮披露并回退实时渲染。
type FrozenBakeOutcome = (BTreeMap<EntityId, Arc<[f32]>>, Vec<Value>, Vec<Value>);

fn bake_frozen_tracks(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &RenderRequest,
    now_ms: u64,
    assets: &dyn AssetStore,
) -> FrozenBakeOutcome {
    let mut pcm_map = BTreeMap::new();
    let mut disclosures = Vec::new();
    let mut warnings = Vec::new();
    let frozen: Vec<EntityId> = project
        .tracks
        .values()
        .filter(|track| track.id != project.master_bus_track_id && track.is_frozen())
        .map(|track| track.id)
        .collect();
    if frozen.is_empty() {
        return (pcm_map, disclosures, warnings);
    }
    // 基线帧数与主渲染同口径，烘焙 PCM 覆盖整条时间轴（含尾巴）。
    let basis_frames = plan_basis(project, request).ok().map(|basis| basis.frames);
    for track_id in frozen {
        match bake_one_frozen_track(
            project,
            track_id,
            project_path,
            request,
            basis_frames,
            now_ms,
            assets,
        ) {
            Ok((pcm, digest, frames)) => {
                disclosures.push(serde_json::json!({
                    "trackId": track_id.to_canonical_string(),
                    "track": project.tracks.get(&track_id).map(|t| t.name.clone()),
                    "digest": digest,
                    "frames": frames,
                    "sampleRate": request.sample_rate.hz(),
                    // T-FIX-2021089：烘焙已补偿的器件延迟帧数（主渲染
                    // 不再重复计入 PDC），回执可回读核对对齐口径。
                    "latencyCompensatedFrames": track_latencies(
                        &project.tracks,
                        request.sample_rate.hz(),
                    )
                    .get(&track_id)
                    .copied()
                    .unwrap_or(0),
                }));
                pcm_map.insert(track_id, pcm);
            }
            Err(detail) => {
                warnings.push(serde_json::json!({
                    "code": "frozenBakeFailed",
                    "trackId": track_id.to_canonical_string(),
                    "track": project.tracks.get(&track_id).map(|t| t.name.clone()),
                    "detail": detail,
                    "hint": "冻结烘焙失败，本次渲染该轨回退实时渲染（内容未锁定）；修复后重新渲染",
                }));
            }
        }
    }
    (pcm_map, disclosures, warnings)
}

fn bake_one_frozen_track(
    project: &YebanProjectV1,
    track_id: EntityId,
    project_path: &Path,
    request: &RenderRequest,
    basis_frames: Option<u64>,
    now_ms: u64,
    assets: &dyn AssetStore,
) -> Result<(Arc<[f32]>, String, u64), String> {
    let mut clone = project.clone();
    let master = clone.master_bus_track_id;
    let edges = clone.routing_graph.audio_edges();
    let ancestors = yeban_model::RoutingGraph::reachable_reverse(&edges, track_id);
    let downstream = yeban_model::RoutingGraph::reachable_forward(&edges, track_id);
    for track in clone.tracks.values_mut() {
        // 试听状态复位；只留冻结轨与其喂入祖先可闻。
        track.solo = false;
        track.solo_safe = false;
        track.mute = track.id != master && !ancestors.contains(&track.id);
    }
    // 中和冻结轨与主总线的混音（烘焙只锁内容，混音在主渲染实时施加），
    // 下游节点清空内容与器件，避免重复处理。
    let neutralize = |clone: &mut YebanProjectV1, id: EntityId, clear_content: bool| {
        if let Some(track) = clone.tracks.get_mut(&id) {
            track.volume_db = 0.0;
            track.pan = 0.0;
            track.delay_samples = None;
            track.invert_polarity = None;
            if clear_content {
                track.devices.clear();
                track.clips.clear();
                track.sampler = None;
            }
            track.automation_lanes.retain(|target, _| {
                !matches!(
                    target,
                    yeban_model::AutomationTarget::TrackVolume { track_id: t }
                    | yeban_model::AutomationTarget::TrackPan { track_id: t }
                    if *t == id
                )
            });
        }
    };
    let is_bus_source = edges.iter().any(|&(_, dest)| dest == track_id);
    let device_automations = device_param_automations(project, request.sample_rate.hz());
    let is_compressing =
        compressing_nodes_with_lanes(&project.tracks, &device_automations).contains(&track_id);
    let pan_auto_active =
        !TrackPanAutomation::new(project, track_id, request.sample_rate.hz()).is_identity();
    let vol_auto_active = track_volume_automation_overrides_static(project, track_id);
    if let Some(track) = clone.tracks.get_mut(&track_id) {
        if is_bus_source || vol_auto_active {
            track.volume_db = 0.0;
        }
        if is_bus_source || is_compressing || pan_auto_active {
            track.pan = 0.0;
        }
        track.delay_samples = None;
        track.invert_polarity = None;
        track.automation_lanes.retain(|target, _| {
            !matches!(
                target,
                yeban_model::AutomationTarget::TrackVolume { track_id: t }
                | yeban_model::AutomationTarget::TrackPan { track_id: t }
                if *t == track_id
            )
        });
    }
    neutralize(&mut clone, master, false);
    if let Some(track) = clone.tracks.get_mut(&master) {
        track.devices.clear();
    }
    for node in downstream {
        if node != track_id && node != master {
            neutralize(&mut clone, node, true);
        }
    }
    // 发送边实时现算，不烘进 PCM。
    clone.routing_graph.edges.retain(|_, edge| {
        edge.kind != yeban_model::RoutingKind::SendToAux || edge.source_node != track_id
    });
    let mut bake_request = request.clone();
    bake_request.format_index = 0;
    bake_request.normalize = false;
    bake_request.frames = basis_frames;
    bake_request.duration_seconds_bits = None;
    bake_request.target_lufs_bits = None;
    bake_request.target_rms_db_bits = None;
    bake_request.target_true_peak_db_bits = None;
    bake_request.channels = 2;
    bake_request.contributions = false;
    bake_request.sample_format = SampleFormat::Float32;
    bake_request.start_tick = None;
    bake_request.end_tick = None;
    bake_request.section = None;
    bake_request.path = None;
    FROZEN_BAKE_IN_PROGRESS.with(|flag| flag.set(true));
    let artifact = build(&clone, project_path, &bake_request, now_ms, assets);
    FROZEN_BAKE_IN_PROGRESS.with(|flag| flag.set(false));
    let artifact = artifact.map_err(|fault| format!("frozen bake render failed: {fault:?}"))?;
    if artifact.channels != 2 {
        return Err(format!(
            "frozen bake artifact is not stereo ({} channels)",
            artifact.channels
        ));
    }
    let end = artifact
        .header_bytes
        .checked_add(artifact.payload_bytes)
        .ok_or_else(|| "frozen bake artifact header + payload overflow".to_owned())?;
    let payload = artifact
        .bytes
        .get(artifact.header_bytes..end)
        .ok_or_else(|| "frozen bake artifact payload out of bounds".to_owned())?;
    if !payload.len().is_multiple_of(4) {
        return Err("frozen bake artifact payload is not f32-aligned".to_owned());
    }
    let samples: Vec<f32> = payload
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect();
    if samples.len() != artifact.frames as usize * 2 {
        return Err("frozen bake artifact frame count does not match payload".to_owned());
    }
    Ok((
        Arc::from(samples.into_boxed_slice()),
        artifact.master_digest.clone(),
        artifact.frames,
    ))
}

/// 执行可取消、带进度回调的主渲染流程（支持 REQ-08/11/12/14）。
pub fn build_cancellable_with_progress(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &RenderRequest,
    now_ms: u64,
    assets: &dyn AssetStore,
    cancel: Option<&AtomicBool>,
    progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
) -> Result<RenderArtifact, Fault> {
    // T-FIX-2020556：冻结轨真烘焙。渲染前把每条冻结轨隔离烘焙成 PCM，
    // 主渲染以烘焙 PCM 替代轨源（内容锁定，推子/声相/自动化混音仍实时）；
    // 烘焙失败响亮警告并回退实时渲染，绝不静默。烘焙自身的隔离渲染由
    // FROZEN_BAKE_IN_PROGRESS 守卫防递归。
    if FROZEN_BAKE_IN_PROGRESS.with(|flag| flag.get()) {
        return build_cancellable_with_progress_inner(
            project,
            project_path,
            request,
            now_ms,
            assets,
            cancel,
            progress,
        );
    }
    let (pcm, disclosures, bake_warnings) =
        bake_frozen_tracks(project, project_path, request, now_ms, assets);
    let previous = FROZEN_BAKE_PCM.with(|slot| slot.borrow_mut().replace(pcm));
    let result = build_cancellable_with_progress_inner(
        project,
        project_path,
        request,
        now_ms,
        assets,
        cancel,
        progress,
    );
    FROZEN_BAKE_PCM.with(|slot| *slot.borrow_mut() = previous);
    let mut artifact = result?;
    artifact.frozen_bakes = disclosures;
    artifact.warnings.extend(bake_warnings);
    Ok(artifact)
}

fn build_cancellable_with_progress_inner(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &RenderRequest,
    now_ms: u64,
    assets: &dyn AssetStore,
    cancel: Option<&AtomicBool>,
    progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
) -> Result<RenderArtifact, Fault> {
    // REQ-14: collect correction devices summary and optionally bypass them cleanly
    let correction_summary = summarize_correction_devices(project, request.disable_corrections);
    let macro_adjusted = static_macro_adjusted_project(project);
    let base_project = macro_adjusted.as_ref().unwrap_or(project);
    let owned_project;
    let active_project: &YebanProjectV1 = if request.disable_corrections {
        let mut cloned = base_project.clone();
        for track in cloned.tracks.values_mut() {
            for dev in &mut track.devices {
                if project.is_correction_device(dev.id, &dev.name) {
                    dev.bypassed = true;
                }
            }
        }
        owned_project = cloned;
        &owned_project
    } else {
        base_project
    };

    // REQ-11: master input trim / auto-headroom calibration
    let mut base_pre_gain_db: f64 = f64::from(active_project.master_input_trim_db().unwrap_or(0.0));
    let mut headroom_calibration: Option<Value> = if active_project.master_input_trim_db().is_some()
    {
        Some(serde_json::json!({
            "mode": "fixed",
            "appliedTrimDb": (base_pre_gain_db * 1000.0).round() / 1000.0,
        }))
    } else {
        None
    };
    let auto_target_peak = request
        .auto_headroom_peak_db()
        .or_else(|| active_project.master_auto_headroom_peak_db());
    if let Some(target_pre_peak_db) = auto_target_peak {
        let mut probe_req = request.clone();
        probe_req.target_lufs_bits = None;
        probe_req.target_true_peak_db_bits = None;
        probe_req.tolerance_lu_bits = None;
        probe_req.max_passes = None;
        let probe = build_single_pass(
            active_project,
            project_path,
            &probe_req,
            now_ms,
            assets,
            cancel,
            None,
            0.0,
        )?;
        if let Some(measured_db) = probe.pre_master_peak_db {
            let trim_db = f64::from((target_pre_peak_db - measured_db).clamp(-24.0, 24.0));
            base_pre_gain_db = trim_db;
            headroom_calibration = Some(serde_json::json!({
                "mode": "auto",
                "targetPreMasterPeakDb": target_pre_peak_db,
                "measuredPreMasterPeakDb": (measured_db * 1000.0).round() / 1000.0,
                "appliedTrimDb": (trim_db * 1000.0).round() / 1000.0,
            }));
        } else {
            headroom_calibration = Some(serde_json::json!({
                "mode": "auto",
                "targetPreMasterPeakDb": target_pre_peak_db,
                "measuredPreMasterPeakDb": Value::Null,
                "appliedTrimDb": 0.0,
            }));
        }
    }

    let mut artifact = if let Some(target_lufs) = request.target_lufs()
        && request.has_master_alignment_options()
    {
        build_master_aligned_multi_pass(
            active_project,
            project_path,
            request,
            target_lufs,
            now_ms,
            assets,
            cancel,
            progress,
            base_pre_gain_db,
        )?
    } else {
        build_single_pass(
            active_project,
            project_path,
            request,
            now_ms,
            assets,
            cancel,
            progress,
            base_pre_gain_db,
        )?
    };
    if request.normalize
        && let Some(Value::Object(ref mut obj)) = headroom_calibration
    {
        obj.insert("overriddenByNormalize".to_owned(), Value::from(true));
    }
    if auto_target_peak.is_some()
        && request.target_lufs().is_some()
        && let Some(Value::Object(ref mut obj)) = headroom_calibration
    {
        obj.insert("overriddenByTargetLufs".to_owned(), Value::from(true));
    }
    artifact.headroom_calibration = headroom_calibration;
    artifact.correction_devices = correction_summary;
    Ok(artifact)
}

#[allow(clippy::too_many_arguments)]
fn build_master_aligned_multi_pass(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &RenderRequest,
    target_lufs: f32,
    now_ms: u64,
    assets: &dyn AssetStore,
    cancel: Option<&AtomicBool>,
    progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
    initial_pre_gain_db: f64,
) -> Result<RenderArtifact, Fault> {
    let target_tp = request
        .target_true_peak_db()
        .unwrap_or(mastering::DEFAULT_TRUE_PEAK_CEILING_DBTP);
    let tol_lu = request.tolerance_lu().unwrap_or(TARGET_TOLERANCE_LU);
    let max_passes = request.max_passes.unwrap_or(3).clamp(1, 8);
    let mut pass_request = request.clone();
    pass_request.target_lufs_bits = None;
    pass_request.target_true_peak_db_bits = None;
    pass_request.tolerance_lu_bits = None;
    pass_request.max_passes = None;
    // 对齐循环每轮用 preGain 调整输入增益再测响度；若每轮还做峰值归一化，
    // 归一化会把输出峰值重新拉回同一目标，preGain 的迭代变化被整体抵消，
    // 目标响度永远无法逼近（同时 normalize 已声明被 targetLufs 覆盖）。
    pass_request.normalize = false;

    let master_has_dynamics = request.mastering_clipper_bits.is_some()
        || project
            .tracks
            .get(&project.master_bus_track_id)
            .is_some_and(|master| {
                master.devices.iter().any(|dev| {
                    !dev.bypassed
                        && dev.params.iter().any(|p| {
                            let n = p.name.to_ascii_lowercase();
                            n.starts_with("limiter_")
                                || n.starts_with("clipper_")
                                || n.starts_with("mb_")
                        })
                })
            });

    let mut pre_gain_db = initial_pre_gain_db;
    let mut passes_json: Vec<Value> = Vec::new();
    let mut converged = false;
    let mut reason: Option<&'static str> = None;
    let mut advice: Option<String> = None;
    let mut prev_lufs: Option<f32> = None;
    let mut last_artifact: Option<RenderArtifact> = None;
    let mut initial_peak_before: Option<f32> = None;
    let mut initial_lufs: Option<f32> = None;

    for pass_idx in 1..=max_passes {
        let artifact = build_single_pass(
            project,
            project_path,
            &pass_request,
            now_ms,
            assets,
            cancel,
            progress,
            pre_gain_db,
        )?;
        if initial_peak_before.is_none() {
            // Undo pass-1 pre-gain when reporting the raw pre-gain input peak.
            let raw_scale = 10.0_f32.powf(-(pre_gain_db as f32) / 20.0);
            initial_peak_before = Some(artifact.peak_before * raw_scale);
        }
        let lufs = artifact.loudness.measured_lufs;
        if initial_lufs.is_none() {
            initial_lufs = lufs;
        }
        let tp = artifact.true_peak_dbtp;
        let peak_db = if artifact.peak_after > 0.0 && artifact.peak_after.is_finite() {
            Some(20.0 * libm::log10f(artifact.peak_after))
        } else {
            None
        };
        let delta_db = lufs.map(|v| v - target_lufs);
        passes_json.push(serde_json::json!({
            "pass": pass_idx,
            "lufs": json_f32(lufs),
            "peak": json_f32(peak_db),
            "truePeakDbtp": json_f32(tp),
            "deltaDb": json_f32(delta_db),
            "preGainDb": (pre_gain_db * 1000.0).round() / 1000.0,
        }));
        last_artifact = Some(artifact);

        let Some(got_lufs) = lufs else {
            reason = Some("silentOrUnmeasurable");
            advice = Some("渲染输出为静音或短于 BS.1770 门控窗口，无法测量综合响度".to_owned());
            break;
        };
        let delta = got_lufs - target_lufs;
        let lufs_ok = delta.abs() <= tol_lu;
        let tp_ok = tp.is_none_or(|v| v <= target_tp + 0.05);
        if lufs_ok && tp_ok {
            converged = true;
            break;
        }
        if pass_idx == max_passes {
            reason = Some(if !tp_ok {
                "truePeakCeilingExceeded"
            } else {
                "maxPassesReached"
            });
            advice = Some(format!(
                "已达最大迭代轮数 ({max_passes})，当前响度 {got_lufs:.2} LUFS (目标 {target_lufs:.2} LUFS, 误差 {delta:+.2} dB)；建议增大 maxPasses、降低 targetLufs 或调整母带 clipper/limiter 工作点"
            ));
            break;
        }
        if let Some(prev) = prev_lufs
            && (got_lufs - prev).abs() < 0.02
            && delta < -tol_lu
        {
            reason = Some("limiterOrClipperSaturated");
            advice = Some(format!(
                "母带限幅/削波器已饱和（连续两轮响度停滞在 {got_lufs:.2} LUFS，低于目标 {target_lufs:.2} LUFS）；建议降低 targetLufs、提高限幅上限或更换 clipper_curve"
            ));
            break;
        }
        prev_lufs = Some(got_lufs);

        let mut step_db = f64::from((target_lufs - got_lufs).clamp(-18.0, 18.0));
        if !tp_ok && delta < -tol_lu {
            reason = Some("truePeakCeilingConflict");
            advice = Some(format!(
                "真峰值已超过上限 {target_tp:.2} dBTP 且响度仍低于目标 {target_lufs:.2} LUFS；建议启用母带限幅器/削波器（如 legacy-master-tanh-2x）或降低 targetLufs"
            ));
            break;
        }
        if !tp_ok {
            let over = f64::from(tp.unwrap_or(target_tp) - target_tp);
            step_db = (-over - 0.1).min(step_db);
        } else if step_db > 0.0
            && !master_has_dynamics
            && let Some(tp_val) = tp
            && f64::from(tp_val) + step_db > f64::from(target_tp) + 0.05
        {
            let headroom = (f64::from(target_tp) - f64::from(tp_val)).max(0.0);
            if headroom < 0.02 {
                reason = Some("truePeakCeilingBound");
                advice = Some(format!(
                    "无母带限幅/削波器件时受限于真峰值上限 {target_tp:.2} dBTP（当前响度 {got_lufs:.2} LUFS，目标 {target_lufs:.2} LUFS）；建议加载 legacy-master-tanh-2x 或降低 targetLufs"
                ));
                break;
            }
            step_db = headroom;
        }
        pre_gain_db = (pre_gain_db + step_db).clamp(-36.0, 36.0);
    }

    let mut final_artifact = last_artifact.expect("max_passes >= 1 guarantees at least one pass");
    // Restore original caller request (pass_request cleared targetLufs/toleranceLu/maxPasses)
    // and report the initial pre-gain peak for peak.before (ISS-MY4LB887-8A88EA / ISS-MY4LAZYL-4BEA4A).
    final_artifact.request = request.clone();
    if let Some(raw_peak) = initial_peak_before {
        final_artifact.peak_before = raw_peak;
    }
    final_artifact.loudness.target_lufs = Some(target_lufs);
    final_artifact.loudness.tolerance_lu = tol_lu;
    final_artifact.loudness.true_peak_ceiling_dbtp = Some(target_tp);
    final_artifact.loudness.before_gain_lufs = initial_lufs;
    final_artifact.loudness.applied_gain_db =
        match (initial_lufs, final_artifact.loudness.measured_lufs) {
            (Some(before), Some(after)) => Some(after - before),
            _ => Some(0.0),
        };
    final_artifact.loudness.mastering_clipper = request.mastering_clipper();
    final_artifact.loudness.mastering_limiter = request.effective_mastering_limiter();
    if let Some(got) = final_artifact.loudness.measured_lufs {
        final_artifact.loudness.delta_lu = Some(got - target_lufs);
        final_artifact.loudness.verdict = if converged {
            VERDICT_PASS
        } else {
            VERDICT_FAIL
        };
    } else {
        final_artifact.loudness.verdict = VERDICT_UNMEASURABLE;
    }
    final_artifact.master_alignment = Some(serde_json::json!({
        "targetLufs": target_lufs,
        "targetTruePeakDb": target_tp,
        "toleranceLu": tol_lu,
        "maxPasses": max_passes,
        "converged": converged,
        "reason": reason,
        "advice": advice,
        "appliedPreGainDb": (pre_gain_db * 1000.0).round() / 1000.0,
        "passes": passes_json,
    }));
    if let Some(warning) = normalize_ignored_by_target_lufs_warning(request) {
        final_artifact.warnings.push(warning);
    }
    if let Some(warning) = normalize_overrides_headroom_warning(request, project) {
        final_artifact.warnings.push(warning);
    }
    if !converged {
        final_artifact.warnings.push(serde_json::json!({
            "code": "masterAlignmentNotConverged",
            "message": advice.clone().unwrap_or_else(|| format!("母带响度未能收敛到目标 {target_lufs:.2} LUFS")),
            "reason": reason,
            "targetLufs": target_lufs,
            "toleranceLu": tol_lu,
        }));
        let reason_text = reason.unwrap_or("masterAlignmentNotConverged");
        let message = format!(
            "母带响度对齐未收敛 ({reason_text}): 实测 {:.2} LUFS / {:.2} dBTP, 目标 {target_lufs:.2} LUFS (容差 {tol_lu:.2} LU) / 上限 {target_tp:.2} dBTP; 已拒绝落盘以免交付未达标母带{}",
            final_artifact.loudness.measured_lufs.unwrap_or(f32::NAN),
            final_artifact.true_peak_dbtp.unwrap_or(f32::NAN),
            advice
                .as_ref()
                .map(|text| format!(": {text}"))
                .unwrap_or_default()
        );
        let alignment = final_artifact
            .master_alignment
            .clone()
            .unwrap_or(Value::Null);
        let loudness = final_artifact.loudness.to_value();
        let warnings = final_artifact.warnings.clone();
        return Err(render_failed(
            message,
            serde_json::json!({
                "reason": reason_text,
                "stage": "masterAlignment",
                "outputWritten": false,
                "path": final_artifact.path.display().to_string(),
                "request": request.to_value(),
                "truePeakDbtp": json_f32(final_artifact.true_peak_dbtp),
                "loudness": loudness,
                "masterAlignment": alignment,
                "warnings": warnings,
                "advice": advice,
            }),
        ));
    }
    Ok(final_artifact)
}

/// Bounded 2-entry pre-lossy master PCM cache shared across consecutive format
/// exports (WAV / FLAC / MP3 / OGG) of the exact same project and render params.
const MASTER_PCM_CACHE_MAX_ENTRIES: usize = 2;
const MASTER_PCM_CACHE_MAX_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone)]
struct PreLossyMasterRender {
    output: RenderOutput,
    nodes_len: usize,
    source_nodes: Vec<EntityId>,
    empty_source_nodes: Vec<EntityId>,
    sidechain_edges_in_routing_graph: usize,
    sidechain_edges_summed_as_ordinary_audio: usize,
    sidechain_edges_declared_without_key_input: usize,
    sidechain_lane_edges_evaluated: usize,
    lane_chains_declared: usize,
    lane_chains_applied_total: usize,
    unrouted_warning: Option<Value>,
    unsupported: BTreeSet<&'static str>,
    counts: BTreeMap<&'static str, u64>,
    automation: AutomationReport,
    asset_reports: BTreeMap<AssetHash, AudioAssetReport>,
    plugins_executed: Vec<String>,
    plugins_not_executed: Vec<String>,
    duration_source: &'static str,
    effective_tail_seconds: f64,
    effective_tail_source: &'static str,
    export_end_warning: Option<Value>,
    silent_tail_warning: Option<Value>,
    ir_fallback_warnings: Vec<Value>,
    render_range: Option<RenderRange>,
    tail_fade_frames: u64,
    sidechain_skips: Vec<SidechainSkip>,
    dynamics_meters: Vec<Value>,
    ir_sources: Vec<Value>,
    sample_delay_devices: Vec<Value>,
    reports: Vec<SourceReport>,
    pre_master_peak: f32,
    pre_master_peak_db: Option<f32>,
    peak_before: f32,
    normalize_applied: bool,
    normalize_note: Option<&'static str>,
    normalize_true_peak_trim_db: Option<f32>,
    loudness_outcome: Option<mastering::NormalizeOutcome>,
    sfz_default_veltrack_applied_regions: usize,
    pitch_bandlimit_findings: Vec<Value>,
}

static MASTER_PCM_CACHE: std::sync::Mutex<
    std::collections::VecDeque<(String, PreLossyMasterRender)>,
> = std::sync::Mutex::new(std::collections::VecDeque::new());

/// Clear the cached pre-lossy master PCM entries (used by cache tests).
#[allow(dead_code)]
pub fn clear_master_pcm_cache() {
    if let Ok(mut cache) = MASTER_PCM_CACHE.lock() {
        cache.clear();
    }
}

fn sfz_dependency_fingerprint(project: &YebanProjectV1, project_path: &Path) -> Option<String> {
    let base_dir = project_path.parent().filter(|p| !p.as_os_str().is_empty());
    let mut visited = BTreeSet::new();
    let mut pending = Vec::new();
    for track in project.tracks.values() {
        let Some(sampler) = track.sampler.as_ref() else {
            continue;
        };
        let raw = Path::new(&sampler.path);
        let resolved = if raw.is_absolute() {
            raw.to_path_buf()
        } else if let Some(dir) = base_dir {
            dir.join(raw)
        } else {
            raw.to_path_buf()
        };
        if visited.insert(resolved.clone()) {
            pending.push(resolved);
        }
    }
    if pending.is_empty() {
        return Some(String::new());
    }
    const MAX_SFZ_DEP_FILES: usize = 256;
    let mut entries = Vec::new();
    while let Some(path) = pending.pop() {
        if entries.len() >= MAX_SFZ_DEP_FILES {
            return None;
        }
        let meta = std::fs::metadata(&path).ok()?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0u128, |d| d.as_nanos());
        entries.push(format!("{}:{}:{mtime}", path.display(), meta.len()));
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("sfz"))
            && meta.len() <= 2 * 1024 * 1024
        {
            let text = std::fs::read_to_string(&path).ok()?;
            let sfz_dir = path.parent().unwrap_or_else(|| Path::new(""));
            let mut default_path = String::new();
            for raw_line in text.lines() {
                let line = raw_line.split("//").next().unwrap_or("").trim();
                if let Some(rest) = line.strip_prefix("#include") {
                    let inc = rest.trim().trim_matches('"').trim_matches('\'');
                    if !inc.is_empty() {
                        let inc_path = sfz_dir.join(inc.replace('\\', "/"));
                        if visited.insert(inc_path.clone()) {
                            pending.push(inc_path);
                        }
                    }
                    continue;
                }
                if let Some(idx) = line.find("default_path=") {
                    let tail = &line[idx + "default_path=".len()..];
                    let val = tail.split_whitespace().next().unwrap_or("");
                    default_path = val.replace('\\', "/");
                }
                if let Some(idx) = line.find("sample=") {
                    let tail = &line[idx + "sample=".len()..];
                    let val = tail.split_whitespace().next().unwrap_or("");
                    if !val.is_empty() && !val.starts_with('*') {
                        let normalized = val.replace('\\', "/");
                        let sample_path = if Path::new(&normalized).is_absolute() {
                            PathBuf::from(normalized)
                        } else if default_path.is_empty() {
                            sfz_dir.join(normalized)
                        } else {
                            sfz_dir.join(&default_path).join(normalized)
                        };
                        if visited.insert(sample_path.clone()) {
                            pending.push(sample_path);
                        }
                    }
                }
            }
        }
    }
    entries.sort();
    Some(entries.join(";"))
}

fn master_pcm_cache_key(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &RenderRequest,
    assets: &dyn AssetStore,
    extra_master_gain_db: f64,
) -> Option<String> {
    let sfz_fp = sfz_dependency_fingerprint(project, project_path)?;
    let project_digest = store::digest_of_project(project).ok()?;
    let mut key = String::with_capacity(512);
    use std::fmt::Write as _;
    let fb = FROZEN_BAKE_IN_PROGRESS.with(std::cell::Cell::get);
    let hasfb = FROZEN_BAKE_PCM.with(|slot| slot.borrow().as_ref().is_some_and(|m| !m.is_empty()));
    // Exhaustive destructuring (no `..`) guarantees any new RenderRequest field
    // is consciously either hashed into the PCM cache key or documented below
    // as not affecting pre-lossy master PCM (fixes ISS-MYBVUQRF-0F06DB).
    let RenderRequest {
        format_index,
        sample_rate,
        normalize,
        frames,
        duration_seconds_bits,
        target_lufs_bits,
        target_rms_db_bits,
        channels,
        mastering_clipper_bits,
        path,
        contributions,
        threads,
        threads_requested,
        sample_format,
        sample_limits,
        start_tick,
        end_tick,
        section,
        adm,
        target_true_peak_db_bits,
        tolerance_lu_bits,
        max_passes,
        auto_headroom_peak_db_bits,
        disable_corrections,
        auto_limiter,
        mastering_limiter_bits,
        tail_seconds_bits,
        pre_roll_seconds_bits,
        automation_detail,
    } = request;
    // Fields that do not affect pre-lossy master PCM bytes:
    let _ = (
        format_index,      // container/codec encoding happens after cache lookup
        path,              // output destination path
        contributions,     // extra per-track mute-one renders happen separately
        threads_requested, // clamp disclosure only; effective `threads` is hashed
        sample_format,     // quantization/packing happens after cache lookup
        section,           // echo metadata; tick bounds are hashed
        adm,               // BW64 metadata chunks written during encoding
        automation_detail, // receipt verbosity only
    );
    let _ = write!(
        key,
        "p={project_digest}|sfzfp={sfz_fp}|sr={}|f={frames:?}|dur={duration_seconds_bits:?}|st={start_tick:?}|et={end_tick:?}|norm={normalize}|lufs={target_lufs_bits:?}|rms={target_rms_db_bits:?}|ch={channels}|clip={mastering_clipper_bits:?}|lim={mastering_limiter_bits:?}|ttp={target_true_peak_db_bits:?}|tol={tolerance_lu_bits:?}|mp={max_passes:?}|ah={auto_headroom_peak_db_bits:?}|dc={disable_corrections}|al={auto_limiter}|tail={tail_seconds_bits:?}|pre={pre_roll_seconds_bits:?}|th={threads:?}|eg={}|sl={sample_limits:?}|fb={fb}|hasfb={hasfb}",
        sample_rate.hz(),
        extra_master_gain_db.to_bits(),
    );
    // Fingerprint referenced audio assets by hash and byte length.
    let mut seen_assets = BTreeSet::new();
    for entry in project.clip_pool.values() {
        if let ClipContent::Audio { asset, .. } = &entry.content
            && seen_assets.insert(asset.as_str().to_owned())
        {
            let len = assets.asset(asset).map_or(0usize, |b| b.len());
            let _ = write!(key, "|a={}:{len}", asset.as_str());
        }
    }
    Some(store::digest_of(key.as_bytes()))
}

#[allow(clippy::too_many_arguments)]
fn build_single_pass(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &RenderRequest,
    now_ms: u64,
    assets: &dyn AssetStore,
    cancel: Option<&AtomicBool>,
    progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
    extra_master_gain_db: f64,
) -> Result<RenderArtifact, Fault> {
    let path = request.output_path(project_path)?;
    store::guard_file_output(&path, Some(project_path), request.format())?;
    if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
        return Err(Fault::render_cancelled());
    }
    let cache_key =
        master_pcm_cache_key(project, project_path, request, assets, extra_master_gain_db);
    let cached_hit = cache_key.as_ref().and_then(|k| {
        MASTER_PCM_CACHE.lock().ok().and_then(|mut cache| {
            let pos = cache.iter().position(|(ck, _)| ck == k)?;
            let entry = cache.remove(pos)?;
            let cloned = entry.1.clone();
            cache.push_back(entry);
            Some(cloned)
        })
    });
    let pre = match cached_hit {
        Some(hit) => hit,
        None => {
            let fresh = build_pre_lossy_master_render(
                project,
                project_path,
                request,
                assets,
                cancel,
                progress,
                extra_master_gain_db,
            )?;
            let byte_len = fresh
                .output
                .samples
                .len()
                .saturating_mul(std::mem::size_of::<f32>());
            if let Some(k) = cache_key
                && byte_len <= MASTER_PCM_CACHE_MAX_BYTES
                && let Ok(mut cache) = MASTER_PCM_CACHE.lock()
            {
                if let Some(pos) = cache.iter().position(|(ck, _)| ck == &k) {
                    cache.remove(pos);
                }
                while cache.len() >= MASTER_PCM_CACHE_MAX_ENTRIES {
                    cache.pop_front();
                }
                cache.push_back((k, fresh.clone()));
            }
            fresh
        }
    };
    finish_single_pass_after_lossy(project, path, request, now_ms, cancel, pre)
}

#[allow(clippy::too_many_arguments)]
fn build_pre_lossy_master_render(
    project: &YebanProjectV1,
    project_path: &Path,
    request: &RenderRequest,
    assets: &dyn AssetStore,
    cancel: Option<&AtomicBool>,
    progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
    extra_master_gain_db: f64,
) -> Result<PreLossyMasterRender, Fault> {
    let sample_rate = request.sample_rate.hz();
    let mut latencies = track_latencies(&project.tracks, sample_rate);
    let probe = probe_subgraph(project, sample_rate)
        .map_err(|error| render_error("渲染计划探针编译", &error))?;
    let nodes = probe.nodes;
    let all_source_nodes = probe.source_nodes;
    let bus_source_nodes = probe.bus_source_nodes;
    let rendered_edges = probe.rendered_edges;
    let unrouted_warning = unrouted_tracks_warning(project, &nodes);
    let (empty_source_nodes, source_nodes): (Vec<EntityId>, Vec<EntityId>) =
        all_source_nodes.iter().copied().partition(|node| {
            *node != project.master_bus_track_id
                && project
                    .tracks
                    .get(node)
                    .is_some_and(|track| !track_has_audible_content(project, track))
        });
    let sidechain_edges_in_routing_graph = project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.kind == RoutingKind::Sidechain)
        .count();
    let lane_chains_declared: usize = project
        .tracks
        .values()
        .map(|track| track.lane_chains.len())
        .sum();
    let mut lane_chains_applied_total = 0usize;
    let sidechain_edges_summed_as_ordinary_audio = rendered_edges
        .iter()
        .filter(|edge_id| {
            project
                .routing_graph
                .edges
                .get(edge_id)
                .is_some_and(|edge| edge.kind == RoutingKind::Sidechain)
        })
        .count();
    let device_automations = device_param_automations(project, sample_rate);
    let forced = forced_insert_instances(&device_automations);
    let compressing = compressing_nodes_with_lanes(&project.tracks, &device_automations);
    let mut unsupported: BTreeSet<&'static str> = BTreeSet::new();
    let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
    let any_solo = project.any_solo_excluding_master();
    // 侧链路由（RoutingKind::Sidechain）已由 RenderPlan 的 key 路由完整支持：
    // render.rs 的 attach_key_armed_nodes 建立 key_routes/key_buffer，
    // 通道条压缩器用 process_stereo_with_key 按外部 key 检波（见 DSP 单测
    // external_key_triggers_duck）。此处旧版把它记入 unsupported 仅是历史
    // 诊断口径，不再重复标记，避免误导为"不支持"。
    let _sidechain_edges_present = project
        .routing_graph
        .edges
        .values()
        .any(|edge| edge.kind == RoutingKind::Sidechain);
    let mut report_source_nodes = all_source_nodes.clone();
    report_source_nodes.extend(bus_source_nodes.iter().copied());
    let automation =
        AutomationReport::from_project(project, &report_source_nodes, &rendered_edges, &nodes);
    if automation.unsupported > 0 {
        note_unsupported(&mut unsupported, &mut counts, "automationLanes");
    }
    let mut asset_cache: BTreeMap<AssetHash, Option<Arc<PreparedAsset>>> = BTreeMap::new();
    let mut asset_reports: BTreeMap<AssetHash, AudioAssetReport> = BTreeMap::new();
    let mut sampler_loads: BTreeMap<EntityId, ArmedSamplerTrack> = BTreeMap::new();
    let mut sampler_failure: Option<Fault> = None;
    let mut sampler_store = sfz::SampleStore::new();
    let mut timbre_project = project.clone();
    timbre_project.audio_config.sample_rate = request.sample_rate;
    for node in &bus_source_nodes {
        if let Some(track) = timbre_project.tracks.get_mut(node) {
            track.volume_db = 0.0;
        }
    }
    // TrackVolume 自动化读取启用且有非空点时静态推子被完全遮蔽：让离线快照/源
    // 以 0 dB 为基座，自动化比率直接等于曲线绝对值，静态 volumeDb 改动不再改变
    // 任何 PCM 位（ISS-MY9T7JG3-5092BA）。
    for (node, track) in timbre_project.tracks.iter_mut() {
        if track_volume_automation_overrides_static(project, *node) {
            track.volume_db = 0.0;
        }
    }
    if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
        return Err(Fault::render_cancelled());
    }
    let timbre =
        EngineTimbre::from_project_armed(&timbre_project, sample_rate as f32, |track, raw| {
            // 武装逐轨装载采样器，是取消前最长的一段准备；逐轨查令牌，
            // 取消后不再装载后续轨（已装载的这一轨无法中断）。
            if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
                if sampler_failure.is_none() {
                    sampler_failure = Some(Fault::render_cancelled());
                }
                return ArmedSfzInput::empty(raw);
            }
            match prepare_sampler_track(
                track,
                raw,
                project,
                project_path,
                sample_rate as f32,
                &mut sampler_store,
                request.sample_limits,
                assets,
            ) {
                Ok((armed, samples, sfz_text)) => {
                    let resolved = armed.load.path.clone();
                    sampler_loads.insert(track, armed);
                    let input = ArmedSfzInput::new(resolved, samples);
                    match sfz_text {
                        Some(text) => input.with_sfz_text(text),
                        None => input,
                    }
                }
                Err(fault) => {
                    if sampler_failure.is_none() {
                        sampler_failure = Some(fault);
                    }
                    ArmedSfzInput::empty(raw)
                }
            }
        });
    if let Some(fault) = sampler_failure {
        return Err(fault);
    }
    let timbre = timbre.map_err(|error| {
        render_failed(
            format!("引擎快照投影/武装失败: {error}"),
            serde_json::json!({
                "reason": "engineSource",
                "cause": error.message(),
                "hint": "工程必须有可用的主总线节点；路由图必须自洽",
            }),
        )
    })?;
    let mut registry: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    let mut pending: Vec<PendingSource> = Vec::new();
    let mut reports: Vec<SourceReport> = Vec::new();
    let mut plugins_executed: Vec<String> = Vec::new();
    let mut plugins_not_executed: Vec<String> = Vec::new();
    let mut plugin_instrument_executed_nodes: BTreeSet<EntityId> = BTreeSet::new();
    let mut sampler_steals: BTreeMap<EntityId, Arc<AtomicU64>> = BTreeMap::new();
    let mut frozen_baked_nodes: BTreeSet<EntityId> = BTreeSet::new();
    let mut end_tick = 0u64;
    for (node, bus_source) in source_nodes
        .iter()
        .map(|node| (*node, false))
        .chain(bus_source_nodes.iter().map(|node| (*node, true)))
    {
        if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
            return Err(Fault::render_cancelled());
        }
        let track = project.tracks.get(&node).ok_or_else(|| {
            render_failed(
                "路由图里的源节点没有对应的音轨, 无法知道该渲染什么",
                serde_json::json!({ "node": node.to_canonical_string() }),
            )
        })?;
        let (mut source, mut effects, mut report, lane_applied) = build_source(
            &timbre_project,
            &timbre,
            track,
            sample_rate,
            any_solo,
            assets,
            &mut asset_cache,
            &mut asset_reports,
            &sampler_loads,
            &mut sampler_steals,
            &mut unsupported,
            &mut counts,
            compressing.contains(&node),
            bus_source,
        )?;
        lane_chains_applied_total += lane_applied;
        // T-FIX-2020556：冻结轨以烘焙 PCM 替代轨源（器件链已烘进 PCM，
        // 宿主效果器不再重复执行）；推子/声相自动化仍在 TrackSource 内实时。
        let frozen_pcm = FROZEN_BAKE_PCM.with(|slot| {
            slot.borrow()
                .as_ref()
                .and_then(|map| map.get(&node).cloned())
        });
        if let Some(pcm) = frozen_pcm {
            source.frozen_pcm = Some(pcm);
            source.frozen_gain = if report.audible { 1.0 } else { 0.0 };
            source.frozen_pan = (1.0, 1.0);
            source.midi = None;
            source.plugin = None;
            source.clips.clear();
            effects.clear();
            report.kind = FROZEN_SOURCE_KIND;
            frozen_baked_nodes.insert(node);
        }
        end_tick = end_tick.max(report.end_tick);
        if report.kind == "plugin-instrument"
            && let Some(index) = yeban_render::plugin_hosting::hosted_instrument_index(track)
        {
            plugins_executed.push(yeban_render::plugin_hosting::executed_label(
                &track.name,
                &track.devices[index].name,
                DeviceKind::ExternalInstrument,
            ));
            plugin_instrument_executed_nodes.insert(node);
        }
        for index in yeban_render::plugin_hosting::hosted_effect_indices(track) {
            plugins_executed.push(yeban_render::plugin_hosting::executed_label(
                &track.name,
                &track.devices[index].name,
                DeviceKind::ExternalEffect,
            ));
        }
        reports.push(report);
        pending.push((node, source, effects));
    }
    for &node in &nodes {
        let Some(track) = project.tracks.get(&node) else {
            continue;
        };
        if node == project.master_bus_track_id {
            plugins_not_executed.extend(
                yeban_render::plugin_hosting::unexecuted_master_bus_labels(track),
            );
            continue;
        }
        for unhosted in yeban_render::plugin_hosting::unhosted_external_devices_for_chain(track) {
            plugins_not_executed.push(yeban_render::plugin_hosting::not_executed_label(
                &track.name,
                &unhosted.name,
                unhosted.kind,
                unhosted.reason,
            ));
        }
        let has_own_source = source_nodes.contains(&node) || bus_source_nodes.contains(&node);
        if !has_own_source {
            for index in yeban_render::plugin_hosting::hosted_effect_indices(track) {
                plugins_not_executed.push(yeban_render::plugin_hosting::not_executed_label(
                    &track.name,
                    &track.devices[index].name,
                    DeviceKind::ExternalEffect,
                    "无源总线轨，效果器不接",
                ));
            }
        }
        if let Some(index) = yeban_render::plugin_hosting::hosted_instrument_index(track)
            && !plugin_instrument_executed_nodes.contains(&node)
        {
            let reason = if has_own_source {
                "音频片段轨，乐器不接"
            } else {
                "无源音轨，乐器不接"
            };
            plugins_not_executed.push(yeban_render::plugin_hosting::not_executed_label(
                &track.name,
                &track.devices[index].name,
                DeviceKind::ExternalInstrument,
                reason,
            ));
        }
    }
    end_tick = end_tick.max(
        empty_source_nodes
            .iter()
            .filter_map(|node| project.tracks.get(node))
            .filter_map(|track| audible_end_tick(project, track))
            .max()
            .unwrap_or(0),
    );
    for &node in &empty_source_nodes {
        registry.insert(node, Box::new(SilentSource));
    }
    for &node in &nodes {
        if source_nodes.contains(&node) {
            continue;
        }
        if let Some(track) = project.tracks.get(&node)
            && audible_end_tick(project, track).is_some()
        {
            note_unsupported(&mut unsupported, &mut counts, "busTrackClips");
        }
    }
    let max_clip_offset = all_source_nodes
        .iter()
        .filter_map(|node| project.tracks.get(node))
        .flat_map(|track| track.clips.values())
        .filter(|placement| project.placement_is_audible(placement))
        .map(|placement| placement.offset_samples.unwrap_or(0))
        .max()
        .unwrap_or(0)
        .max(0);
    let natural_last_note_frames =
        math::frames_at_tick(end_tick, PPQ, &project.tempo(), sample_rate)
            .saturating_add(u64::try_from(max_clip_offset).unwrap_or(0));
    let resolved_duration = resolve_export_duration(
        project,
        request,
        natural_last_note_frames,
        sample_rate,
        &project.tempo(),
    );
    let export_end_warning = resolved_duration.warning;
    let frames = resolved_duration.frames;
    let duration_source = resolved_duration.duration_source;
    let apply_tail_fade_flag = resolved_duration.apply_tail_fade;
    if frames == 0 {
        return Err(render_failed(
            "工程里没有可渲染的内容 (0 帧)",
            serde_json::json!({
                "endTick": end_tick,
                "sourceNodes": source_nodes
                    .iter()
                    .map(|node| node.to_canonical_string())
                    .collect::<Vec<_>>(),
                "hint": "需要至少一个未静音的 MIDI 音符或可渲染的音频片段摆放",
            }),
        ));
    }
    let tail_frames = tail_frames_for(request.tail_seconds_bits, sample_rate);
    let (_, render_range) =
        resolve_render_budget(request, &project.tempo(), sample_rate, frames, tail_frames)?;
    let mut peak_taps: BTreeMap<EntityId, Arc<AtomicU32>> = BTreeMap::new();
    for (node, mut source, effects) in pending {
        source.clamp_to(frames);
        let peak_bits = Arc::new(AtomicU32::new(0));
        peak_taps.insert(node, Arc::clone(&peak_bits));
        let mut boxed: Box<dyn AudioSource> = Box::new(source);
        let effect_slots = project
            .tracks
            .get(&node)
            .map(yeban_render::plugin_hosting::hosted_effect_indices)
            .unwrap_or_default();
        for (effect_pos, mut instance) in effects.into_iter().enumerate() {
            let param_lanes = effect_slots
                .get(effect_pos)
                .copied()
                .map(|slot_index| {
                    yeban_render::plugin_hosting::collect_external_plugin_param_lanes(
                        project,
                        node,
                        slot_index,
                        sample_rate,
                        instance.as_mut(),
                    )
                })
                .unwrap_or_default();
            boxed = Box::new(
                PluginEffectSource::new(instance, boxed, node, f64::from(sample_rate), 8192)
                    .map_err(|error| {
                        render_failed(
                            format!("效果器激活失败: {error}"),
                            serde_json::json!({
                                "reason": "pluginEffectActivate",
                                "node": node.to_canonical_string(),
                            }),
                        )
                    })?
                    .with_param_lanes(param_lanes),
            );
        }
        let boxed: Box<dyn AudioSource> = Box::new(PeakTap::new(boxed, peak_bits));
        registry.insert(node, boxed);
    }
    let duration_source = if render_range.is_some() {
        "request.range"
    } else {
        duration_source
    };
    let (effective_tail_seconds, effective_tail_source) = effective_tail_summary(
        duration_source,
        frames,
        tail_frames,
        natural_last_note_frames,
        sample_rate,
        render_range.is_some(),
    );
    // T-FIX-2020340: explicit duration far beyond content end pads a silent
    // tail; name it in warnings instead of padding silently. Partial-range
    // renders are delimited by startTick/endTick, so they are excluded.
    let silent_tail_warning = if render_range.is_none() {
        silent_tail_padding_warning(
            frames,
            natural_last_note_frames,
            sample_rate,
            duration_source,
        )
    } else {
        None
    };
    let pre_roll_frames = render_range.map_or(0, |range| {
        yeban_model::render_range::pre_roll_frames(
            range.start_frame,
            sample_rate,
            request.pre_roll_seconds_bits.map(f64::from_bits),
        )
    });
    let options = RenderOptions {
        tail_frames,
        pre_roll_frames,
        compensate_output_latency: true,
        ..RenderOptions::l1(
            render_range.map_or(frames, |range| range.frames()),
            MASTER_CHANNELS,
            sample_rate,
            project.rng_seed,
        )
    };
    let options = match render_range {
        Some(range) => RenderOptions {
            start_frame: range.start_frame,
            ..options
        },
        None => options,
    };
    let options = match request.threads {
        Some(threads) => options.with_threads(threads),
        None => options,
    };
    // REQ-02 / REQ-12 / REQ-13: 卷积混响（含外置 IR 与参数化合成 IR）+ 采样延迟模式回显
    let project_dir = project_path.parent();
    let mut ir_sources: Vec<Value> = Vec::new();
    let mut ir_slot_index: BTreeMap<(EntityId, usize), usize> = BTreeMap::new();
    let mut ir_fallback_warnings: Vec<Value> = Vec::new();
    let mut sample_delay_devices: Vec<Value> = Vec::new();
    for track in project.tracks.values() {
        let mut conv_slot_on_track = 0usize;
        for device in &track.devices {
            if device.bypassed {
                continue;
            }
            // REQ-13: SampleDelay 模式回显
            let mut has_sd_param = false;
            let mut sd_samples: f32 = 0.0;
            let mut sd_frac: f32 = 0.0;
            let mut sd_cyclic = false;
            for p in &device.params {
                match p.name.to_ascii_lowercase().as_str() {
                    "sample_delay_samples" | "delay_samples" => {
                        has_sd_param = true;
                        sd_samples = p.value;
                    }
                    "sample_delay_frac" | "delay_frac" => {
                        has_sd_param = true;
                        sd_frac = p.value;
                    }
                    "sample_delay_cyclic" | "delay_cyclic" => {
                        has_sd_param = true;
                        sd_cyclic = p.value >= 0.5;
                    }
                    _ => {}
                }
            }
            if has_sd_param {
                let mode = if sd_cyclic {
                    "cyclic"
                } else if sd_frac.abs() > 1.0e-5 {
                    "fractional"
                } else {
                    "integer"
                };
                sample_delay_devices.push(serde_json::json!({
                    "trackId": track.id.to_canonical_string(),
                    "trackName": track.name,
                    "deviceId": device.id.to_canonical_string(),
                    "deviceName": device.name,
                    "mode": mode,
                    "delaySamples": sd_samples.round() as i32,
                    "delayFrac": (f64::from(sd_frac) * 10_000.0).round() / 10_000.0,
                    "cyclic": sd_cyclic,
                }));
            }

            // REQ-02 / REQ-12: 覆盖全部卷积混响器件（外置 IR + 参数化合成 IR）
            let ir_spec = device
                .ir_asset
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let is_conv = yeban_render::inserts::is_convolution_reverb_device(device);
            if ir_spec.is_none() && !is_conv {
                continue;
            }
            let source = match ir_spec {
                None => "parameterized",
                Some(spec) => {
                    if let Ok(h) = AssetHash::parse(spec) {
                        if assets.asset(&h).is_some() {
                            "cas"
                        } else {
                            "synthesized"
                        }
                    } else if let Some(hash_text) = project.embedded_samples.get(spec)
                        && let Ok(h) = AssetHash::parse(hash_text)
                        && assets.asset(&h).is_some()
                    {
                        "embedded"
                    } else if yeban_render::inserts::resolve_external_ir_bytes(spec, project_dir)
                        .is_some()
                    {
                        "external"
                    } else if super::embed_samples::looks_like_external_ir_path(spec) {
                        "synthesized"
                    } else {
                        "builtin"
                    }
                }
            };
            let mut conv_wet = 0.25_f32;
            let mut conv_dry = 1.0_f32;
            let mut conv_wet_trim_db = 0.0_f32;
            for p in &device.params {
                match p.name.to_ascii_lowercase().as_str() {
                    "conv_wet" | "conv_wet_mix" | "ir_wet" => conv_wet = p.value,
                    "conv_dry" | "ir_dry" => conv_dry = p.value,
                    "conv_wet_trim_db" | "wet_trim_db" | "ir_wet_trim_db" => {
                        conv_wet_trim_db = p.value
                    }
                    _ => {}
                }
            }
            let wet_eff = conv_wet.max(0.0) * libm::powf(10.0, conv_wet_trim_db / 20.0);
            let wet_dry_ratio_db = if wet_eff > 1.0e-6 && conv_dry > 1.0e-6 {
                Some(((20.0 * libm::log10f(wet_eff / conv_dry)) * 1000.0).round() / 1000.0)
            } else {
                None
            };
            let entry_idx = ir_sources.len();
            ir_sources.push(serde_json::json!({
                "trackId": track.id.to_canonical_string(),
                "trackName": track.name,
                "deviceId": device.id.to_canonical_string(),
                "deviceName": device.name,
                "irAsset": ir_spec.map(Value::from).unwrap_or(Value::Null),
                "source": source,
                "wet": conv_wet,
                "dry": conv_dry,
                "wetTrimDb": conv_wet_trim_db,
                "parameterWetDryRatioDb": wet_dry_ratio_db,
                "wetDryRatioDb": wet_dry_ratio_db,
                "measuredWetDryRatioDb": Value::Null,
            }));
            if is_conv {
                ir_slot_index.insert((track.id, conv_slot_on_track), entry_idx);
                conv_slot_on_track += 1;
            }
            if source == "synthesized"
                && let Some(spec) = ir_spec
            {
                ir_fallback_warnings.push(serde_json::json!({
                    "code": "irFallbackSynthesized",
                    "trackId": track.id.to_canonical_string(),
                    "trackName": track.name,
                    "deviceId": device.id.to_canonical_string(),
                    "deviceName": device.name,
                    "irAsset": spec,
                    "message": format!("卷积混响外置 IR `{spec}` 不可读且无内嵌副本，已退化为合成脉冲响应"),
                }));
            }
        }
    }
    let ir_resolver = |spec: &str| {
        if let Ok(h) = AssetHash::parse(spec) {
            return assets.asset(&h).map(<[u8]>::to_vec);
        }
        if let Some(hash_text) = project.embedded_samples.get(spec)
            && let Ok(h) = AssetHash::parse(hash_text)
            && let Some(bytes) = assets.asset(&h)
        {
            return Some(bytes.to_vec());
        }
        yeban_render::inserts::resolve_external_ir_bytes(spec, project_dir)
    };
    let mut inserts = project_inserts_with_forced_instances_and_ir(
        &project.tracks,
        sample_rate,
        project.bpm,
        &forced,
        &ir_resolver,
    );
    if !frozen_baked_nodes.is_empty() {
        inserts.retain(|node, _| !frozen_baked_nodes.contains(node));
        // T-FIX-2021089：烘焙 PCM 已在隔离渲染里做过输出延迟补偿
        // （器件延迟已 trim 对齐），冻结轨器件不再执行，其延迟不得再
        // 计入主渲染 PDC，否则冻结轨被二次 trim 提前（如 Saturation
        // 过采样 31 帧）。与引擎快照对冻结轨延迟清零同口径。
        for node in &frozen_baked_nodes {
            latencies.insert(*node, 0);
        }
    }
    let tempo = project.tempo();
    let mut tempo_points = vec![(0_u64, tempo.base_bpm())];
    if !tempo.is_constant() {
        for (tick, bpm) in tempo.points() {
            if let Some(frame) = tempo.frames_at_tick(tick, yeban_model::PPQ, sample_rate) {
                tempo_points.push((frame, bpm));
            }
        }
    }
    let mut plan = RenderPlan::compile_with_latencies_and_inserts_and_phase(
        &project.routing_graph,
        project.master_bus_track_id,
        options,
        &latencies,
        &inserts,
        &project_phase_align(&project.tracks),
    )
    .map_err(|error| render_error("渲染计划编译", &error))?
    .with_tempo_points(tempo_points);
    for automation in send_gain_automations(project, sample_rate).into_values() {
        plan.attach_send_automation(automation);
    }
    for automation in device_automations.into_values().flatten() {
        plan.attach_device_param_automation(automation);
    }
    plan.attach_key_armed_nodes(&compressing);
    plan.attach_lane_key_routes(&lane_key_layouts(project, sample_rate));
    let sidechain_skips = plan.sidechain_skips().to_vec();
    let sidechain_lane_edges_evaluated = plan.lane_key_evaluated_edge_ids().len();
    let sidechain_edges_declared_without_key_input =
        sidechain_edges_in_routing_graph - plan.key_evaluated_edge_ids().len();
    let solo_audible = yeban_render::resolve_project_solo_audibility(project);
    for &node in &nodes {
        if node == project.master_bus_track_id {
            continue;
        }
        let is_source = source_nodes.contains(&node);
        if is_source && !compressing.contains(&node) {
            continue;
        }
        let Some(track) = project.tracks.get(&node) else {
            continue;
        };
        let mut stage = OutputStage::new();
        if !is_source {
            let is_audible = solo_audible
                .get(&track.id)
                .copied()
                .unwrap_or_else(|| project.track_is_audible(track.id));
            let static_volume_db = if track_volume_automation_overrides_static(project, node) {
                0.0
            } else {
                track.volume_db
            };
            let bus_gain = if is_audible {
                db_to_linear(static_volume_db)
            } else {
                0.0
            };
            stage = stage.with_gain(bus_gain);
            if track
                .automation_lanes
                .keys()
                .any(|target| matches!(target, AutomationTarget::TrackVolume { .. }))
                || macro_cascade_reaches(project, &AutomationTarget::TrackVolume { track_id: node })
            {
                stage = stage.with_gain_automation(TrackGainAutomation::new(
                    &timbre_project,
                    node,
                    sample_rate,
                ));
            }
        }
        let pan_automation = TrackPanAutomation::new(project, node, sample_rate);
        let static_pan = if pan_automation.is_identity() {
            track.pan
        } else {
            0.0
        };
        stage = stage
            .with_pan(static_pan, pan_gains)
            .with_pan_mode(track.pan_mode);
        if !pan_automation.is_identity() {
            stage = stage.with_pan_automation(pan_automation, pan_gains);
        }
        plan.attach_output_stage(node, stage);
    }
    let mut master_pan_automation: Option<TrackPanAutomation> = None;
    if let Some(master) = project.tracks.get(&project.master_bus_track_id) {
        let automation = TrackPanAutomation::new(project, master.id, sample_rate);
        let static_pan = if automation.is_identity() {
            master.pan
        } else {
            0.0
        };
        plan.attach_output_stage(
            master.id,
            OutputStage::new()
                .with_pan(static_pan, pan_gains)
                .with_pan_mode(master.pan_mode),
        );
        if !automation.is_identity() {
            master_pan_automation = Some(automation);
        }
    }
    if let Some(master) = project.tracks.get(&project.master_bus_track_id) {
        let master_static_db = if track_volume_automation_overrides_static(project, master.id) {
            0.0
        } else {
            master.volume_db
        };
        let master_gain = if master.mute {
            0.0
        } else {
            db_to_linear(master_static_db + extra_master_gain_db as f32)
        };
        let automation = TrackGainAutomation::new(&timbre_project, master.id, sample_rate);
        plan.attach_input_stage(
            master.id,
            InputStage::new()
                .with_gain(master_gain)
                .with_gain_automation(automation),
        );
    }
    let mut output = plan
        .execute_with_progress_cancellable(registry, progress, cancel)
        .map_err(|error| {
            if matches!(error, RenderError::Cancelled) {
                Fault::render_cancelled()
            } else {
                render_error("渲染执行", &error)
            }
        })?;
    if let Some(automation) = master_pan_automation.as_mut() {
        let frames = output.samples.len() / MASTER_CHANNELS;
        automation.apply_pan_block(
            &mut output.samples,
            render_range.map_or(0, |range| range.start_frame),
            frames,
            MASTER_CHANNELS,
            pan_gains,
        );
    }
    // REQ-03: 导出终点/截断尾帧淡出（与 CLI 共用同一实现）；内部冻结烘焙不提前淡出，
    // 否则外层主渲染会再次淡出导致轨道尾帧双重衰减。
    let mut tail_fade_frames = 0_u64;
    if apply_tail_fade_flag && !FROZEN_BAKE_IN_PROGRESS.with(std::cell::Cell::get) {
        // 与 apply_tail_fade 同口径预判实际淡出帧数（尾帧近静音时
        // 它是 no-op，披露 frames=0/applied=false）。
        let total_frames = output.samples.len() / MASTER_CHANNELS;
        if total_frames > 0 {
            let last_base = (total_frames - 1) * MASTER_CHANNELS;
            let tail_mag = output.samples[last_base..last_base + MASTER_CHANNELS]
                .iter()
                .fold(0.0_f32, |acc, &s| acc.max(s.abs()));
            if tail_mag > 1.0e-5 {
                tail_fade_frames = (((f64::from(sample_rate) * 0.005).round() as u64).max(1))
                    .min(total_frames as u64);
            }
        }
        apply_tail_fade(&mut output.samples, MASTER_CHANNELS, sample_rate);
    }
    output.digest = RenderOutput::digest_of_cancellable(&output.samples, cancel)
        .ok_or_else(Fault::render_cancelled)?;
    let dynamics_meters: Vec<Value> = plan
        .insert_meter_readings()
        .into_iter()
        .map(|m| {
            let track = project.tracks.get(&m.node);
            let track_name = track.map_or("", |t| t.name.as_str());
            let round2 = |v: f32| (v * 100.0).round() / 100.0;
            let mean = |v: Option<f32>| v.map(round2);
            let mb = m.multiband_max_reduction_db;
            // T-FIX-2020453：逐 insert 身份有界披露，读数能对到具体设备。
            let mut devices: Vec<Value> = Vec::new();
            let mut devices_omitted = 0_usize;
            if let Some(track) = track {
                for (slot_index, device) in track.devices.iter().enumerate() {
                    let mut families: Vec<&str> = Vec::new();
                    for param in &device.params {
                        if let Some((group, _)) = crate::effect_params::recognise(&param.name)
                            && matches!(
                                group.id,
                                "dynamics"
                                    | "channelStrip"
                                    | "gate"
                                    | "limiter"
                                    | "deesser"
                                    | "multibandComp"
                            )
                            && !families.contains(&group.id)
                        {
                            families.push(group.id);
                        }
                    }
                    if families.is_empty() {
                        continue;
                    }
                    if devices.len() >= 16 {
                        devices_omitted += 1;
                        continue;
                    }
                    devices.push(serde_json::json!({
                        "slotIndex": slot_index,
                        "deviceId": device.id.to_canonical_string(),
                        "deviceName": device.name,
                        "bypassed": device.bypassed,
                        "families": families,
                    }));
                }
            }
            serde_json::json!({
                "trackId": m.node.to_canonical_string(),
                "trackName": track_name,
                "devices": devices,
                "devicesOmitted": devices_omitted,
                "stripFrames": m.strip_frames,
                "gainReductions": m.gain_reductions,
                "maxReductionDb": round2(m.max_reduction_db),
                "meanReductionDb": mean(m.mean_reduction_db),
                "currentReductionDb": round2(m.current_reduction_db),
                "detectorLevelDb": round2(m.detector_level_db),
                "limiterMaxReductionDb": round2(m.limiter_max_reduction_db),
                "limiterMeanReductionDb": mean(m.limiter_mean_reduction_db),
                "gateMaxReductionDb": round2(m.gate_max_reduction_db),
                "gateMeanReductionDb": mean(m.gate_mean_reduction_db),
                "deesserMaxReductionDb": round2(m.deesser_max_reduction_db),
                "deesserMeanReductionDb": mean(m.deesser_mean_reduction_db),
                "multibandMaxReductionDb": [round2(mb[0]), round2(mb[1]), round2(mb[2])],
                "multibandMeanReductionDb": m.multiband_mean_reduction_db
                    .map(|v| [round2(v[0]), round2(v[1]), round2(v[2])]),
            })
        })
        .collect();
    for reading in plan.convolution_energy_readings() {
        if let Some(&idx) = ir_slot_index.get(&(reading.node, reading.slot_index))
            && let Some(obj) = ir_sources.get_mut(idx).and_then(Value::as_object_mut)
        {
            let measured = reading
                .measured_wet_dry_ratio_db
                .map(|db| (db * 1000.0).round() / 1000.0);
            obj.insert(
                "measuredWetDryRatioDb".to_owned(),
                measured.map(Value::from).unwrap_or(Value::Null),
            );
            obj.insert(
                "dryEnergySum".to_owned(),
                Value::from(reading.dry_energy_sum),
            );
            obj.insert(
                "wetEnergySum".to_owned(),
                Value::from(reading.wet_energy_sum),
            );
            obj.insert(
                "dryRmsDb".to_owned(),
                reading
                    .dry_rms_db
                    .map(|db| Value::from((db * 1000.0).round() / 1000.0))
                    .unwrap_or(Value::Null),
            );
            obj.insert(
                "wetRmsDb".to_owned(),
                reading
                    .wet_rms_db
                    .map(|db| Value::from((db * 1000.0).round() / 1000.0))
                    .unwrap_or(Value::Null),
            );
        }
    }
    for report in &mut reports {
        if let Some(bits) = peak_taps.get(&report.node) {
            report.peak = f32::from_bits(bits.load(Ordering::Relaxed));
        }
        if let Some(counter) = sampler_steals.get(&report.node)
            && let Some(sampler) = &mut report.sampler
        {
            sampler.voice_steals = counter.load(Ordering::Relaxed);
        }
    }
    let pre_master_peak = output.pre_master_peak;
    let pre_master_peak_db = if pre_master_peak > 0.0 && pre_master_peak.is_finite() {
        Some(20.0 * libm::log10f(pre_master_peak))
    } else {
        None
    };
    if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
        return Err(Fault::render_cancelled());
    }
    let peak_before = math::peak_of(&output.samples);
    let mut normalize_applied = false;
    let mut normalize_note = None;
    let mut normalize_true_peak_trim_db = None;
    // targetLufs 的母带预设在该函数输出后统一施加并整体改写增益；normalize
    // 的峰值归一化结果会被覆盖（回执同样给出 normalizeIgnoredByTargetLufs），
    // 因此这里不实际缩放，避免把多轮对齐的 preGain 进度抹平。
    let normalize_active =
        request.normalize && request.target_lufs().is_none() && request.target_rms_db().is_none();
    if normalize_active {
        if peak_before > 0.0 {
            let gain = math::normalize_gain(peak_before, NORMALIZE_TARGET);
            math::scale_in_place(&mut output.samples, gain);
            normalize_applied = true;
            if let Some(true_peak) =
                true_peak_dbtp_of_cancellable(sample_rate, &output.samples, cancel)
                && true_peak > NORMALIZE_TRUE_PEAK_CEILING_DBTP
            {
                let trim_db = NORMALIZE_TRUE_PEAK_CEILING_DBTP
                    - true_peak
                    - NORMALIZE_TRUE_PEAK_SAFETY_MARGIN_DB;
                let trim_gain = libm::powf(10.0, trim_db / 20.0);
                math::scale_in_place(&mut output.samples, trim_gain);
                normalize_true_peak_trim_db = Some(trim_db);
            }
        } else {
            normalize_note = Some("全零信号: 峰值为 0, 归一化不改动任何样本");
        }
    }
    let mut loudness_outcome: Option<mastering::NormalizeOutcome> = None;
    // T-FIX-2016184：渲染执行刚结束时查一次令牌——置位时直接按取消终局
    // 返回，不再进后面数秒的真峰值/响度测量（输出反正要丢弃）。
    if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
        return Err(Fault::render_cancelled());
    }
    let effective_limiter = request.effective_mastering_limiter();
    if let Some(target) = request.target_lufs() {
        let frames = output.samples.len() / MASTER_CHANNELS;
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for index in 0..frames {
            left.push(output.samples[index * MASTER_CHANNELS]);
            right.push(output.samples[index * MASTER_CHANNELS + 1]);
        }
        let tp_ceiling = effective_limiter
            .map(|lim| lim.ceiling_db)
            .or_else(|| request.target_true_peak_db())
            .unwrap_or(mastering::DEFAULT_TRUE_PEAK_CEILING_DBTP);
        let preset = mastering::ExportPreset::new(Some(target), Some(tp_ceiling))
            .with_clipper(request.mastering_clipper())
            .with_limiter(effective_limiter);
        if let Some(outcome) = preset.apply(sample_rate, &mut left, &mut right) {
            if outcome.gain_db != 0.0
                || request.mastering_clipper().is_some()
                || effective_limiter.is_some()
            {
                for index in 0..frames {
                    output.samples[index * MASTER_CHANNELS] = left[index];
                    output.samples[index * MASTER_CHANNELS + 1] = right[index];
                }
                output.digest = RenderOutput::digest_of(&output.samples);
            }
            loudness_outcome = Some(outcome);
        }
    } else if request.target_rms_db().is_none()
        && (request.mastering_clipper().is_some() || request.mastering_limiter().is_some())
    {
        let frames = output.samples.len() / MASTER_CHANNELS;
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for index in 0..frames {
            left.push(output.samples[index * MASTER_CHANNELS]);
            right.push(output.samples[index * MASTER_CHANNELS + 1]);
        }
        let preset = mastering::ExportPreset::new(None, None)
            .with_clipper(request.mastering_clipper())
            .with_limiter(request.mastering_limiter());
        if preset.apply(sample_rate, &mut left, &mut right).is_some() {
            for index in 0..frames {
                output.samples[index * MASTER_CHANNELS] = left[index];
                output.samples[index * MASTER_CHANNELS + 1] = right[index];
            }
            output.digest = RenderOutput::digest_of(&output.samples);
        }
    }
    let sfz_default_veltrack_applied_regions = project
        .tracks
        .keys()
        .filter_map(|track_id| timbre.armed_sfz(*track_id))
        .map(|summary| summary.veltrack_default_applied_regions)
        .sum();
    for &node in &nodes {
        if source_nodes.contains(&node) || bus_source_nodes.contains(&node) {
            continue;
        }
        if let Some(track) = project.tracks.get(&node)
            && (track_has_unhandled_dsp_for_chain(track) || lane_chain_has_unhandled_dsp(track))
        {
            note_unsupported(&mut unsupported, &mut counts, "deviceChainDsp");
        }
    }
    let pitch_bandlimit_findings =
        render_pitch_bandlimit_findings(project, sample_rate, &asset_cache, &timbre);
    Ok(PreLossyMasterRender {
        output,
        nodes_len: nodes.len(),
        source_nodes,
        empty_source_nodes,
        sidechain_edges_in_routing_graph,
        sidechain_edges_summed_as_ordinary_audio,
        sidechain_edges_declared_without_key_input,
        sidechain_lane_edges_evaluated,
        lane_chains_declared,
        lane_chains_applied_total,
        unrouted_warning,
        unsupported,
        counts,
        automation,
        asset_reports,
        plugins_executed,
        plugins_not_executed,
        duration_source,
        effective_tail_seconds,
        effective_tail_source,
        export_end_warning,
        silent_tail_warning,
        ir_fallback_warnings,
        render_range,
        tail_fade_frames,
        sidechain_skips,
        dynamics_meters,
        ir_sources,
        sample_delay_devices,
        reports,
        pre_master_peak,
        pre_master_peak_db,
        peak_before,
        normalize_applied,
        normalize_note,
        normalize_true_peak_trim_db,
        loudness_outcome,
        sfz_default_veltrack_applied_regions,
        pitch_bandlimit_findings,
    })
}

#[allow(clippy::too_many_arguments)]
fn finish_single_pass_after_lossy(
    project: &YebanProjectV1,
    path: PathBuf,
    request: &RenderRequest,
    now_ms: u64,
    cancel: Option<&AtomicBool>,
    pre: PreLossyMasterRender,
) -> Result<RenderArtifact, Fault> {
    let sample_rate = request.sample_rate.hz();
    let PreLossyMasterRender {
        mut output,
        nodes_len,
        source_nodes,
        empty_source_nodes,
        sidechain_edges_in_routing_graph,
        sidechain_edges_summed_as_ordinary_audio,
        sidechain_edges_declared_without_key_input,
        sidechain_lane_edges_evaluated,
        lane_chains_declared,
        lane_chains_applied_total,
        unrouted_warning,
        unsupported,
        counts,
        automation,
        asset_reports,
        plugins_executed,
        plugins_not_executed,
        duration_source,
        effective_tail_seconds,
        effective_tail_source,
        export_end_warning,
        silent_tail_warning,
        ir_fallback_warnings,
        render_range,
        tail_fade_frames,
        sidechain_skips,
        dynamics_meters,
        ir_sources,
        sample_delay_devices,
        reports,
        pre_master_peak,
        pre_master_peak_db,
        peak_before,
        normalize_applied,
        normalize_note,
        normalize_true_peak_trim_db,
        loudness_outcome,
        sfz_default_veltrack_applied_regions,
        pitch_bandlimit_findings,
    } = pre;
    // 收尾阶段（finalizing：帧已渲满但仍在测量/编码）也逐段响应取消令牌，
    // cancel 等待归还槽位前尽早退出，不再把 120s 素材的编码整个做完。
    if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
        return Err(Fault::render_cancelled());
    }
    // stereo_dc 描述立体声母带本身，必须在单声道下混前测。
    let stereo_dc = stereo_dc_metrics_interleaved(&output.samples);
    let out_channels = request.output_channels();
    if out_channels == 1 {
        let frames = output.samples.len() / MASTER_CHANNELS;
        let mut mono = Vec::with_capacity(frames);
        for index in 0..frames {
            mono.push(
                (output.samples[index * MASTER_CHANNELS]
                    + output.samples[index * MASTER_CHANNELS + 1])
                    * 0.5,
            );
        }
        output.samples = mono;
        output.digest = RenderOutput::digest_of(&output.samples);
    }
    // targetRmsDb 伺服：按交付声道布局口径施加增益，样本峰值上限截断；
    // 截断/静音导致未达标 ⇒ RENDER_FAILED 响亮失败，不写部分母带。
    let measured_rms_dbfs = rms_dbfs_of(&output.samples);
    let mut rms_applied_gain_db = 0.0_f32;
    let mut rms_gain_bound = "none";
    if let Some(target) = request.target_rms_db() {
        let Some(measured) = measured_rms_dbfs else {
            return Err(
                fault_json!(render_failed, format!("`targetRmsDb` = {target} dBFS 不可达: 母带为静音 (RMS 不可测), 增益伺服无从施加"), "reason": "rmsTargetMissed",
                    "targetRmsDb": target,
                    "measuredRmsDbfs": Value::Null,),
            );
        };
        if let Some(lim_params) = request.effective_mastering_limiter() {
            let base_samples = output.samples.clone();
            let mut drive_db = (target - measured).clamp(-24.0, 24.0);
            let mut best_samples = base_samples.clone();
            let mut best_err = f32::INFINITY;
            let mut best_drive = 0.0_f32;
            for _ in 0..5 {
                let mut cand = base_samples.clone();
                if drive_db != 0.0 {
                    math::scale_in_place(&mut cand, libm::powf(10.0, drive_db / 20.0));
                }
                if out_channels == MASTER_CHANNELS {
                    let frames = cand.len() / MASTER_CHANNELS;
                    let mut left = Vec::with_capacity(frames);
                    let mut right = Vec::with_capacity(frames);
                    for i in 0..frames {
                        left.push(cand[i * MASTER_CHANNELS]);
                        right.push(cand[i * MASTER_CHANNELS + 1]);
                    }
                    mastering::apply_brickwall_limiter(
                        sample_rate,
                        &mut left,
                        &mut right,
                        lim_params,
                    );
                    for i in 0..frames {
                        cand[i * MASTER_CHANNELS] = left[i];
                        cand[i * MASTER_CHANNELS + 1] = right[i];
                    }
                } else {
                    let mut left = cand.clone();
                    let mut right = cand.clone();
                    mastering::apply_brickwall_limiter(
                        sample_rate,
                        &mut left,
                        &mut right,
                        lim_params,
                    );
                    cand = left;
                }
                let achieved = rms_dbfs_of(&cand).unwrap_or(f32::NEG_INFINITY);
                let err = (achieved - target).abs();
                if err < best_err {
                    best_err = err;
                    best_samples = cand;
                    best_drive = drive_db;
                }
                if err <= TARGET_RMS_TOLERANCE_DB * 0.25 {
                    break;
                }
                drive_db = (drive_db + (target - achieved)).clamp(-24.0, 24.0);
            }
            output.samples = best_samples;
            output.digest = RenderOutput::digest_of(&output.samples);
            rms_applied_gain_db = best_drive;
            rms_gain_bound = "rmsTarget";
        } else {
            let wanted_gain_db = target - measured;
            let peak = math::peak_of(&output.samples);
            let peak_dbfs = if peak > 0.0 {
                20.0 * libm::log10f(peak)
            } else {
                f32::NEG_INFINITY
            };
            let max_gain_db = RMS_SERVO_PEAK_CEILING_DBFS - peak_dbfs;
            let gain_db = wanted_gain_db.min(max_gain_db);
            rms_gain_bound = if gain_db < wanted_gain_db {
                "peakCeiling"
            } else {
                "rmsTarget"
            };
            if gain_db != 0.0 {
                math::scale_in_place(&mut output.samples, libm::powf(10.0, gain_db / 20.0));
                output.digest = RenderOutput::digest_of(&output.samples);
            }
            rms_applied_gain_db = gain_db;
        }
        let achieved = rms_dbfs_of(&output.samples).unwrap_or(f32::NEG_INFINITY);
        if (achieved - target).abs() > TARGET_RMS_TOLERANCE_DB {
            return Err(
                fault_json!(render_failed, format!("`targetRmsDb` = {target} dBFS 未达标: 施加增益 {rms_applied_gain_db:.2} dB 后实测 RMS {achieved:.2} dBFS (峰值上限 {RMS_SERVO_PEAK_CEILING_DBFS} dBFS 截断)"), "reason": "rmsTargetMissed",
                    "targetRmsDb": target,
                    "measuredRmsDbfs": measured,
                    "achievedRmsDbfs": achieved,
                    "appliedGainDb": rms_applied_gain_db,
                    "gainBound": rms_gain_bound,
                    "peakCeilingDbfs": RMS_SERVO_PEAK_CEILING_DBFS,),
            );
        }
    }
    // Optional GUI-parity hot-mix limiter (-0.1 dBTP) when caller sets `autoLimiter: true`.
    if request.auto_limiter && request.target_lufs().is_none() && request.target_rms_db().is_none()
    {
        let ceiling_db = -0.1_f32;
        let peak = output
            .samples
            .iter()
            .fold(0.0_f32, |acc, &s| acc.max(s.abs()));
        let peak_db = if peak > 0.0 && peak.is_finite() {
            20.0 * libm::log10f(peak)
        } else {
            f32::NEG_INFINITY
        };
        if peak_db > ceiling_db {
            let ceiling_lin = libm::powf(10.0, ceiling_db / 20.0);
            let gain = (ceiling_lin / peak).clamp(0.0, 1.0);
            math::scale_in_place(&mut output.samples, gain);
            output.digest = RenderOutput::digest_of(&output.samples);
        }
    }
    // Apply lossy headroom attenuation BEFORE receipt measurement so clippedSamples,
    // truePeakDbtp, and integratedLufs reflect the encoded MP3/OGG PCM rather than pre-attenuated samples.
    let mut lossy_headroom_warning: Option<Value> = None;
    let mut lossy_attenuation_db: Option<f32> = None;
    if yeban_render::lossy::is_lossy(request.format()) {
        let gain = yeban_render::lossy::headroom_gain_for_lossy(
            &output.samples,
            u16::try_from(out_channels).unwrap_or(2),
        );
        if gain < 1.0 && gain > 0.0 && gain.is_finite() {
            let attenuation_db = 20.0 * libm::log10f(gain);
            lossy_attenuation_db = Some(attenuation_db);
            math::scale_in_place(&mut output.samples, gain);
            output.digest = RenderOutput::digest_of(&output.samples);
            lossy_headroom_warning = Some(serde_json::json!({
                "code": "lossyHeadroomAttenuated",
                "format": request.format(),
                "attenuationDb": (f64::from(attenuation_db) * 1000.0).round() / 1000.0,
                "message": "lossy encoder headroom protection attenuated output to <= -1.0 dBTP before encoding; receipt metrics reflect attenuated signal",
            }));
        }
    }
    let normalize_overrides_headroom_warning =
        normalize_overrides_headroom_warning(request, project);
    let normalize_ignored_by_target_lufs_warning =
        normalize_ignored_by_target_lufs_warning(request);
    let normalize_ignored_by_target_rms_warning = normalize_ignored_by_target_rms_warning(request);
    let peak_after = math::peak_of(&output.samples);
    let clipped_samples = math::clipped_sample_count(&output.samples);
    let true_peak_dbtp = true_peak_dbtp_of_cancellable(sample_rate, &output.samples, cancel);
    // T-FIX-2016184：真峰值测量本身可达数秒，置位时按取消终局返回
    // （`None` 在此只表示取消，测不出时令牌未置位，照常走后面的流程）。
    if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
        return Err(Fault::render_cancelled());
    }
    let headroom_db = true_peak_dbtp.map(|peak| -peak);
    let warnings: Vec<Value> = clipping_warning(
        clipped_samples,
        true_peak_dbtp,
        headroom_db,
        peak_after,
        &reports,
    )
    .into_iter()
    .chain(normalize_true_peak_unverified_warning(
        request.normalize,
        normalize_applied,
        true_peak_dbtp,
        peak_after,
    ))
    .chain(missing_audio_assets_warning(&reports))
    .chain(sampler_parser_warnings(&reports))
    .chain(sampler_missing_samples_warning(&reports))
    .chain(silent_sources_warning(
        &reports,
        request.start_tick.is_some() || request.end_tick.is_some() || request.frames.is_some(),
    ))
    .chain(incomplete_drum_note_map_warning(
        &project.tracks,
        &source_nodes,
    ))
    .chain(drum_untriggered_notes_warning(project, &source_nodes))
    .chain(plugins_not_executed_warning(&plugins_not_executed))
    .chain(device_chain_dsp_skipped_warning(project, &counts))
    .chain(solo_state_warning(project))
    .chain(unrouted_warning)
    .chain(master_fader_warning(project))
    .chain(master_mute_warning(project))
    .chain(master_solo_warning(project))
    .chain(empty_project_warning(project))
    .chain(sidechain_missing_consumer_warnings(project))
    .chain(muted_sidechain_key_warnings(project, None))
    .chain(sidechain_skips_warning(&sidechain_skips))
    .chain(export_end_warning)
    .chain(silent_tail_warning)
    .chain(render_range.and_then(render_range_clamp_warning))
    .chain(threads_clamped_warning(request))
    .chain(ir_fallback_warnings)
    .chain(lossy_headroom_warning)
    .chain(normalize_overrides_headroom_warning)
    .chain(normalize_silent_master_warning(request, peak_before))
    .chain(normalize_ignored_by_target_lufs_warning)
    .chain(normalize_ignored_by_target_rms_warning)
    .chain(automation_unsupported_warning(&automation))
    .chain(pitch_exceeds_nyquist_warning(
        project,
        sample_rate,
        &pitch_bandlimit_findings,
    ))
    .chain(dc_phase_warnings(&stereo_dc))
    .chain(mono_stereo_metrics_warning(out_channels))
    .chain(stereo_balance_hard_pan_warning(project, &source_nodes))
    .collect();
    let loudness = match request.target_lufs() {
        Some(target) => {
            let mut receipt = LoudnessTarget::from_apply(target, loudness_outcome);
            receipt.mastering_clipper = request.mastering_clipper();
            receipt.mastering_limiter = request.effective_mastering_limiter();
            if lossy_attenuation_db.is_some() || out_channels != MASTER_CHANNELS {
                let post = LoudnessTarget::measure(
                    sample_rate,
                    out_channels,
                    &output.samples,
                    Some(target),
                );
                receipt.measured_lufs = post.measured_lufs;
                receipt.scale_invariant_integrated_lufs = post.scale_invariant_integrated_lufs;
                receipt.delta_lu = post.delta_lu;
                receipt.verdict = post.verdict;
                receipt.measurement_note = post.measurement_note;
            }
            receipt
        }
        None => {
            let mut receipt =
                LoudnessTarget::measure(sample_rate, out_channels, &output.samples, None);
            receipt.mastering_clipper = request.mastering_clipper();
            receipt.mastering_limiter = request.effective_mastering_limiter();
            receipt
        }
    };
    if matches!(loudness.verdict, VERDICT_FAIL | VERDICT_UNMEASURABLE) {
        return Err(loudness.failure());
    }
    if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
        return Err(Fault::render_cancelled());
    }
    let dither_skip_samples =
        render_range.map_or(0, |range| range.start_frame * out_channels as u64);
    let (
        bytes,
        container,
        header_bytes,
        payload_bytes,
        origination_date,
        origination_time,
        originator_reference,
        coding_history,
        bit_depth,
    ) = if yeban_render::lossy::is_lossy(request.format()) {
        let settings = yeban_render::lossy::LossySettings::default();
        let bytes = yeban_render::lossy::encode(
            request.format(),
            &output.samples,
            sample_rate,
            u16::try_from(out_channels).unwrap_or(2),
            settings,
        )
        .map_err(|error| {
            fault_json!(invalid_param, format!("`{}` 编码失败: {error}", request.format()), "field": "format",
                    "reason": "lossyEncodeFailed",
                    "received": request.format(),
                    "supportedFormats": FORMATS,
                    "sampleRate": sample_rate,
                    "detail": error.to_string(),)
        })?;
        let container = match request.format() {
            "mp3" => ContainerName::Mp3,
            _ => ContainerName::Ogg,
        };
        let len = bytes.len();
        (
            bytes,
            container,
            0,
            len,
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            32,
        )
    } else if request.format() == "flac" {
        // FLAC 是原生流而非 WAV 家族容器：不进 `write_master_container`，也不进
        // `ContainerKind`；母带 FLAC 固定 24-bit 无损（确定性舍入、无抖动）。
        let bytes = yeban_render::flac::encode_flac_pcm24(
            &output.samples,
            sample_rate,
            u16::try_from(out_channels).unwrap_or(2),
        )
        .map_err(|error| {
            fault_json!(invalid_param, format!("`flac` 编码失败: {error}"), "field": "format",
                    "reason": "losslessEncodeFailed",
                    "received": "flac",
                    "supportedFormats": FORMATS,
                    "sampleRate": sample_rate,
                    "detail": error.to_string(),)
        })?;
        let len = bytes.len();
        (
            bytes,
            ContainerName::Flac,
            0,
            len,
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            24,
        )
    } else {
        let (bytes, kind, headers, payload, date, time, reference, history) =
            match request.sample_format {
                SampleFormat::Pcm24 => write_master_container(
                    &output.samples,
                    sample_rate,
                    project,
                    request.format(),
                    true,
                    dither_skip_samples,
                    &request.adm,
                    out_channels,
                )?,
                SampleFormat::Float32 => write_stem_container(
                    &output.samples,
                    sample_rate,
                    project,
                    request.format(),
                    dither_skip_samples,
                    out_channels,
                )?,
            };
        (
            bytes,
            ContainerName::from_kind(kind),
            headers,
            payload,
            date,
            time,
            reference,
            history,
            request.sample_format.bit_depth(),
        )
    };
    let project_digest = store::digest_of_project(project)?;
    let lane_chains_unapplied = lane_chains_declared - lane_chains_applied_total;
    let audio_clips: u64 = reports.iter().map(|report| report.audio_clips).sum();
    let audio_clips_unrendered: u64 = reports
        .iter()
        .map(|report| report.audio_clips_unrendered)
        .sum();
    let notes_silenced: u64 = reports.iter().map(|report| report.notes_silenced).sum();
    let notes_ratcheted: u64 = reports.iter().map(|report| report.notes_ratcheted).sum();
    let ratchet_pulses: u64 = reports.iter().map(|report| report.ratchet_pulses).sum();
    Ok(RenderArtifact {
        request: request.clone(),
        path,
        container,
        sample_rate,
        channels: out_channels,
        bit_depth,
        frames: output.frames,
        blocks: output.blocks,
        block_size: L1_BLOCK_SIZE,
        header_bytes,
        payload_bytes,
        sha256: AssetHash::of_bytes(&bytes).as_str().to_owned(),
        stereo_dc,
        solo_track_ids: solo_state_lists(project).0,
        solo_clip_ids: solo_state_lists(project).1,
        frozen_tracks: super::frozen_tracks_value(project),
        frozen_bakes: Vec::new(),
        master_digest: hex(&output.digest),
        longest_path_frames: output.longest_path_frames,
        bytes,
        node_count: nodes_len,
        source_nodes,
        empty_source_nodes,
        sources: reports,
        contributions: None,
        render_range,
        tail_fade_frames,
        audio_clips,
        audio_clips_unrendered,
        notes_silenced,
        notes_ratcheted,
        ratchet_pulses,
        rng_seed: project.rng_seed,
        audio_assets: asset_reports.into_values().collect(),
        pre_master_peak,
        pre_master_peak_db,
        peak_before,
        peak_after,
        clipped_samples,
        true_peak_dbtp,
        headroom_db,
        warnings,
        plugins_executed,
        plugins_not_executed,
        normalize_applied,
        normalize_true_peak_trim_db,
        normalize_note,
        loudness,
        rms: RmsReport {
            target_rms_db: request.target_rms_db(),
            measured_rms_dbfs,
            achieved_rms_dbfs: rms_dbfs_of(&output.samples),
            applied_gain_db: rms_applied_gain_db,
            gain_bound: rms_gain_bound,
            channels: out_channels,
            lossy_attenuation_db,
        },
        originator_reference,
        origination_date,
        origination_time,
        coding_history,
        project_digest,
        rendered_at_unix_ms: now_ms,
        automation,
        sidechain_edges_summed_as_ordinary_audio,
        sidechain_edges_in_routing_graph,
        sidechain_edges_declared_without_key_input,
        sidechain_lane_edges_evaluated,
        lane_chains_declared,
        lane_chains_unapplied,
        unsupported,
        unsupported_counts: counts,
        effective_duration_seconds: output.frames as f64 / f64::from(sample_rate),
        duration_source,
        effective_tail_seconds,
        effective_tail_source,
        sfz_default_amp_veltrack: project.sfz_default_amp_veltrack().unwrap_or(100.0),
        sfz_default_veltrack_configured: project.sfz_default_amp_veltrack().is_some(),
        sfz_default_veltrack_applied_regions,
        ir_sources,
        dynamics_meters,
        sample_delay_devices,
        master_alignment: None,
        headroom_calibration: None,
        correction_devices: None,
        embedded_sample_count: project.embedded_samples.len(),
    })
}

/// ⭐ `ADR-0020`：**逐轨贡献**读数 —— "把这一轨静音，母带变了多少"。
pub fn track_contributions(
    project: &YebanProjectV1,
    project_path: &Path,
    master: &RenderArtifact,
    request: &RenderRequest,
    now_ms: u64,
    assets: &dyn AssetStore,
) -> Result<Vec<TrackContribution>, Fault> {
    track_contributions_with_progress(
        project,
        project_path,
        master,
        request,
        now_ms,
        assets,
        &mut |_, _, _, _| {},
    )
}

/// 与 [`track_contributions`] 同一条实现，额外在每个非 master 轨开始处理前回调
pub fn track_contributions_with_progress(
    project: &YebanProjectV1,
    project_path: &Path,
    master: &RenderArtifact,
    request: &RenderRequest,
    now_ms: u64,
    assets: &dyn AssetStore,
    progress: &mut dyn FnMut(usize, usize, usize, &str),
) -> Result<Vec<TrackContribution>, Fault> {
    track_contributions_with_progress_cancellable(
        project,
        project_path,
        master,
        request,
        now_ms,
        assets,
        progress,
        None,
    )
}

/// 与 [`track_contributions_with_progress`] 相同，另在基线/每条轨的整曲渲染前后
/// 传播协作取消令牌；置位时返回 [`Fault::render_cancelled`]，不产出半份 contribution。
#[allow(clippy::too_many_arguments)]
pub fn track_contributions_with_progress_cancellable(
    project: &YebanProjectV1,
    project_path: &Path,
    master: &RenderArtifact,
    request: &RenderRequest,
    now_ms: u64,
    assets: &dyn AssetStore,
    progress: &mut dyn FnMut(usize, usize, usize, &str),
    cancel: Option<&AtomicBool>,
) -> Result<Vec<TrackContribution>, Fault> {
    let cancelled = || cancel.is_some_and(|token| token.load(Ordering::Relaxed));
    let basis = RenderRequest {
        format_index: request.format_index,
        sample_rate: request.sample_rate,
        normalize: false,
        frames: Some(master.frames),
        duration_seconds_bits: None,
        target_lufs_bits: None,
        target_rms_db_bits: None,
        channels: 2,
        mastering_clipper_bits: None,
        mastering_limiter_bits: None,
        path: None,
        contributions: false,
        threads: request.threads,
        threads_requested: request.threads_requested,
        sample_format: request.sample_format,
        sample_limits: request.sample_limits,
        start_tick: None,
        end_tick: None,
        section: None,
        adm: AdmMetadata::empty(),
        target_true_peak_db_bits: None,
        tolerance_lu_bits: None,
        max_passes: None,
        auto_headroom_peak_db_bits: None,
        disable_corrections: request.disable_corrections,
        auto_limiter: false,
        tail_seconds_bits: None,
        pre_roll_seconds_bits: None,
        automation_detail: AutomationDetail::Summary,
    };
    // ISS-MY7YT7CD-EA0DE4：autoHeadroom 下每次静音重渲染若重新自动校准，会悄悄
    // 把被静音轨的缺口再拉回目标峰值，delta 失真。这里固定母带回执里的实际校准
    // 增益（appliedTrimDb）作为统一前级 trim 再测 delta，保持同一把尺子。
    let applied_calibration_trim_db = master
        .headroom_calibration
        .as_ref()
        .and_then(|value| value.get("appliedTrimDb"))
        .and_then(Value::as_f64);
    let fixed_project_storage;
    let contribution_project: &YebanProjectV1 = if let Some(trim_db) = applied_calibration_trim_db {
        let mut clone = project.clone();
        clone.set_master_auto_headroom_peak_db(None);
        clone.set_master_input_trim_db(Some(trim_db as f32));
        fixed_project_storage = clone;
        &fixed_project_storage
    } else {
        project
    };
    if cancelled() {
        return Err(Fault::render_cancelled());
    }
    let baseline = build_cancellable(
        contribution_project,
        project_path,
        &basis,
        now_ms,
        assets,
        cancel,
    )?;
    if cancelled() {
        return Err(Fault::render_cancelled());
    }
    let reference = decode_master_payload(&baseline)?;
    let mut rows = Vec::with_capacity(project.tracks.len());
    let total_tracks = project.tracks.len().saturating_sub(1);
    let mut tracks_processed = 0_usize;
    let mut extra_renders_completed = 1_usize;
    for (&track_id, track) in &project.tracks {
        if track_id == project.master_bus_track_id {
            continue;
        }
        if cancelled() {
            return Err(Fault::render_cancelled());
        }
        progress(
            tracks_processed,
            total_tracks,
            extra_renders_completed,
            &track.name,
        );
        if project.track_effective_mute(track_id) {
            rows.push(TrackContribution {
                track_id,
                name: track.name.clone(),
                already_muted: true,
                frozen: track.is_frozen(),
                delta_rms_dbfs: None,
                delta_peak_dbfs: None,
                reason: Some("muted"),
            });
            tracks_processed = tracks_processed.saturating_add(1);
            continue;
        }
        let mut muted_project = contribution_project.clone();
        muted_project
            .tracks
            .get_mut(&track_id)
            .expect("轨来自同一份 tracks 遍历")
            .mute = true;
        let muted =
            build_cancellable(&muted_project, project_path, &basis, now_ms, assets, cancel)?;
        if cancelled() {
            return Err(Fault::render_cancelled());
        }
        let muted_samples = decode_master_payload(&muted)?;
        let (delta_rms_dbfs, delta_peak_dbfs) = delta_levels(&reference, &muted_samples)?;
        let reason = if delta_rms_dbfs.is_none() && delta_peak_dbfs.is_none() {
            if track.clips.is_empty() && track.sampler.is_none() {
                Some("emptyTrack")
            } else if !project.track_is_audible(track_id) {
                Some("soloExcluded")
            } else {
                Some("noAudibleEffect")
            }
        } else {
            None
        };
        rows.push(TrackContribution {
            track_id,
            name: track.name.clone(),
            already_muted: false,
            frozen: track.is_frozen(),
            delta_rms_dbfs,
            delta_peak_dbfs,
            reason,
        });
        tracks_processed = tracks_processed.saturating_add(1);
        extra_renders_completed = extra_renders_completed.saturating_add(1);
    }
    if cancelled() {
        return Err(Fault::render_cancelled());
    }
    Ok(rows)
}

/// 从母带容器字节里解出 24-bit PCM 负载（符号扩展后除以 2^23）。
fn decode_master_payload(artifact: &RenderArtifact) -> Result<Vec<f32>, Fault> {
    if artifact.bit_depth != OUTPUT_BIT_DEPTH {
        return Err(render_failed(
            format!("逐轨贡献只解码 {OUTPUT_BIT_DEPTH}-bit 负载"),
            serde_json::json!({ "bitDepth": artifact.bit_depth }),
        ));
    }
    let end = artifact
        .header_bytes
        .checked_add(artifact.payload_bytes)
        .ok_or_else(|| {
            render_failed(
                "母带负载区间溢出",
                serde_json::json!({
                    "headerBytes": artifact.header_bytes,
                    "payloadBytes": artifact.payload_bytes,
                }),
            )
        })?;
    let payload = artifact
        .bytes
        .get(artifact.header_bytes..end)
        .ok_or_else(|| {
            render_failed(
                "母带负载区间超出文件字节",
                serde_json::json!({
                    "bytes": artifact.bytes.len(),
                    "headerBytes": artifact.header_bytes,
                    "payloadBytes": artifact.payload_bytes,
                }),
            )
        })?;
    if payload.len() % 3 != 0 {
        return Err(render_failed(
            "母带负载字节数不是 3 的倍数",
            serde_json::json!({ "payloadBytes": payload.len() }),
        ));
    }
    let mut samples = Vec::with_capacity(payload.len() / 3);
    for sample in payload.as_chunks::<3>().0 {
        let raw = i32::from_le_bytes([sample[0], sample[1], sample[2], 0]) << 8 >> 8;
        samples.push(raw as f32 / 8_388_608.0);
    }
    Ok(samples)
}

/// 两次母带样本的逐样本差（RMS / 峰值，dBFS）；逐样本全等 ⇒ `None`。
fn delta_levels(reference: &[f32], muted: &[f32]) -> Result<(Option<f64>, Option<f64>), Fault> {
    if reference.len() != muted.len() {
        return Err(render_failed(
            "逐轨贡献的两次渲染负载长度不同",
            serde_json::json!({
                "referenceSamples": reference.len(),
                "mutedSamples": muted.len(),
            }),
        ));
    }
    if reference.is_empty() {
        return Ok((None, None));
    }
    let mut sum_squares = 0.0_f64;
    let mut peak = 0.0_f64;
    for (baseline, muted) in reference.iter().zip(muted) {
        let delta = f64::from(*baseline) - f64::from(*muted);
        sum_squares += delta * delta;
        peak = peak.max(delta.abs());
    }
    let rms = (sum_squares / reference.len() as f64).sqrt();
    Ok((dbfs(rms), dbfs(peak)))
}

/// 线性幅度 → dBFS；0 ⇒ `None`（⛔ 不报 `-inf`）。
fn dbfs(amplitude: f64) -> Option<f64> {
    (amplitude > 0.0).then(|| 20.0 * libm::log10(amplitude))
}

/// `yeban_render_master` / `yeban_render_sfz_wav` 的容器入口：**24-bit 整数 PCM**。
#[allow(clippy::type_complexity)]
#[allow(clippy::too_many_arguments)]
pub(super) fn write_master_container(
    samples: &[f32],
    sample_rate: u32,
    project: &YebanProjectV1,
    format: &str,
    with_bext: bool,
    dither_skip_samples: u64,
    adm: &AdmMetadata,
    channels: usize,
) -> Result<
    (
        Vec<u8>,
        ContainerKind,
        usize,
        usize,
        String,
        String,
        String,
        String,
    ),
    Fault,
> {
    encode_container_with_format(
        samples,
        sample_rate,
        project,
        format,
        with_bext,
        SampleFormat::Pcm24,
        dither_skip_samples,
        adm,
        channels,
    )
}

/// ⭐ `ADR-0030` D2：**分轨（stem）**容器入口 —— 32-bit IEEE 浮点、无抖动、不写 `bext`。
#[allow(clippy::type_complexity)]
pub(super) fn write_stem_container(
    samples: &[f32],
    sample_rate: u32,
    project: &YebanProjectV1,
    format: &str,
    dither_skip_samples: u64,
    channels: usize,
) -> Result<
    (
        Vec<u8>,
        ContainerKind,
        usize,
        usize,
        String,
        String,
        String,
        String,
    ),
    Fault,
> {
    encode_container_with_format(
        samples,
        sample_rate,
        project,
        format,
        false,
        SampleFormat::Float32,
        dither_skip_samples,
        &AdmMetadata::empty(),
        channels,
    )
}

/// **落盘字节的唯一编码器**：抖动/量化 → RIFF/RF64/BW64 容器（+ 可选 `bext`）。
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn encode_container_with_format(
    samples: &[f32],
    sample_rate: u32,
    project: &YebanProjectV1,
    format: &str,
    with_bext: bool,
    sample_format: SampleFormat,
    dither_skip_samples: u64,
    adm: &AdmMetadata,
    channels: usize,
) -> Result<
    (
        Vec<u8>,
        ContainerKind,
        usize,
        usize,
        String,
        String,
        String,
        String,
    ),
    Fault,
> {
    let mut rng = dither_rng_for(project.rng_seed, project.master_bus_track_id);
    for _ in 0..dither_skip_samples.saturating_mul(2) {
        rng.next_unit();
    }
    let pcm = quantize(samples, sample_format.quantize_to(), &mut rng);
    let payload = pcm.to_le_bytes();
    let (origination_date, origination_time) = if with_bext {
        math::bext_stamp(project.metadata.created_at_unix_ms)
    } else {
        (String::new(), String::new())
    };
    let originator_reference = if with_bext {
        project.id.to_canonical_string()
    } else {
        String::new()
    };
    let coding_history = if with_bext {
        format!(
            "A=PCM,F={sample_rate},W={},M={},T=Yeban-MCP",
            sample_format.bit_depth(),
            if channels == 1 { "mono" } else { "stereo" }
        )
    } else {
        String::new()
    };
    let bext = with_bext.then(|| {
        let mut bext =
            Bext::for_project(&originator_reference, &origination_date, &origination_time);
        bext.coding_history.clone_from(&coding_history);
        bext
    });
    let (bytes, kind, header_bytes, payload_bytes) = encode_interleaved_container(
        samples,
        sample_rate,
        format,
        &payload,
        bext,
        sample_format,
        adm,
        channels,
    )?;
    Ok((
        bytes,
        kind,
        header_bytes,
        payload_bytes,
        origination_date,
        origination_time,
        originator_reference,
        coding_history,
    ))
}

/// **容器写入器本体**（唯一）：交织 `f32` ⇒ 容器字节（位深/浮点由 [`SampleFormat`] 决定）。
#[allow(clippy::too_many_arguments)]
fn encode_interleaved_container(
    samples: &[f32],
    sample_rate: u32,
    format: &str,
    payload: &[u8],
    bext: Option<Bext>,
    sample_format: SampleFormat,
    adm: &AdmMetadata,
    channels: usize,
) -> Result<(Vec<u8>, ContainerKind, usize, usize), Fault> {
    let preferred = match format {
        "rf64" => ContainerKind::Rf64,
        "bw64" => ContainerKind::Bw64,
        _ => ContainerKind::Riff,
    };
    let frames = u64::try_from(samples.len() / channels.max(1)).unwrap_or(0);
    let channels = u16::try_from(channels).unwrap_or(u16::MAX);
    let container_format = match sample_format {
        SampleFormat::Pcm24 => PcmFormat::integer(channels, sample_rate, sample_format.bit_depth()),
        SampleFormat::Float32 => PcmFormat::float(channels, sample_rate, sample_format.bit_depth()),
    };
    let container_plan = ContainerPlan::for_payload_with_adm(
        preferred,
        container_format,
        payload.len() as u64,
        frames,
        bext,
        adm.clone(),
    );
    let header_bytes = container_plan.header_bytes().len();
    let payload_bytes = payload.len();
    let mut bytes = Vec::with_capacity(header_bytes + payload_bytes + 1);
    write_container(&mut bytes, &container_plan, payload).map_err(|error| {
        render_failed(
            "容器编码失败",
            serde_json::json!({ "rf64Error": format!("{error:?}") }),
        )
    })?;
    Ok((bytes, container_plan.kind, header_bytes, payload_bytes))
}

/// **无 `bext`** 的交织 `f32` ⇒ 24-bit 容器字节（录音工具用；支持单声道/立体声）。
pub(super) fn encode_container_without_bext(
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    dither_seed: u32,
) -> Result<(Vec<u8>, usize, usize), Fault> {
    let mut rng = DeterministicDitherRng::new(dither_seed);
    let pcm = quantize(samples, BitDepth::Int24, &mut rng);
    let payload = pcm.to_le_bytes();
    let (bytes, _kind, header_bytes, payload_bytes) = encode_interleaved_container(
        samples,
        sample_rate,
        "wav",
        &payload,
        None,
        SampleFormat::Pcm24,
        &AdmMetadata::empty(),
        channels.into(),
    )?;
    Ok((bytes, header_bytes, payload_bytes))
}

/// 一个保留节点是不是**源节点**（没有入边）。
pub(super) fn is_source_node(plan: &RenderPlan, node: EntityId) -> bool {
    plan.bus_reduction_order(node)
        .is_none_or(|inputs| inputs.is_empty())
}

/// 一次**探针**渲染计划的三个落点视图（不渲染一个样本）。
pub(super) struct ProbeSubgraph {
    /// 保留子图里的全部节点（`RenderPlan::nodes()`）。
    pub(super) nodes: Vec<EntityId>,
    /// 其中的源节点（没有入边的节点；主总线也算）。
    pub(super) source_nodes: Vec<EntityId>,
    /// 其中的**总线源节点**：保留子图里有入边、非主总线、且自带片段摆放的节点
    pub(super) bus_source_nodes: Vec<EntityId>,
    /// 保留子图里的全部边（`RenderPlan::edge_ids()`）。
    pub(super) rendered_edges: Vec<EntityId>,
}

/// 本轨是否还有任何**可发声内容**（用于 `emptySources`，T-FIX-2003177）。
fn track_has_audible_content(project: &YebanProjectV1, track: &TrackV3) -> bool {
    if track.sampler.is_some()
        || yeban_render::plugin_hosting::hosted_instrument_index(track).is_some()
    {
        return true;
    }
    track.clips.values().any(
        |placement| match project.clip_pool.get(&placement.clip_id) {
            None => true,
            Some(entry) => match &entry.content {
                ClipContent::Midi { notes } => !notes.is_empty(),
                ClipContent::Audio { .. } => true,
            },
        },
    )
}

/// 编译一次探针计划并取出三个落点视图。
pub(super) fn probe_subgraph(
    project: &YebanProjectV1,
    sample_rate: u32,
) -> Result<ProbeSubgraph, RenderError> {
    let latencies = track_latencies(&project.tracks, sample_rate);
    let probe = RenderOptions::l1(1, MASTER_CHANNELS, sample_rate, project.rng_seed);
    let plan = RenderPlan::compile_with_latencies(
        &project.routing_graph,
        project.master_bus_track_id,
        probe,
        &latencies,
    )?;
    let nodes = plan.nodes();
    let source_nodes = nodes
        .iter()
        .copied()
        .filter(|node| is_source_node(&plan, *node))
        .collect();
    let bus_source_nodes = nodes
        .iter()
        .copied()
        .filter(|node| {
            *node != project.master_bus_track_id
                && !is_source_node(&plan, *node)
                && project
                    .tracks
                    .get(node)
                    .is_some_and(|track| !track.clips.is_empty())
        })
        .collect();
    let rendered_edges = plan.edge_ids();
    Ok(ProbeSubgraph {
        nodes,
        source_nodes,
        bus_source_nodes,
        rendered_edges,
    })
}

/// `yeban_edit_automation` 读侧的**离线落点**读数。
pub(super) struct OfflineLaneStatus {
    /// 渲染器是否消费这个目标（与 `data.automation[].supported` 同义）。
    pub(super) supported: bool,
    /// 没有落点时的原因（`None` = 有落点）。
    pub(super) residual: Option<LaneResidual>,
    /// 探针编译失败的原因（`None` = 探针正常）。
    pub(super) error: Option<String>,
}

/// 判定一条目标在离线渲染里会不会被应用（写侧读数的唯一入口）。
pub(super) fn offline_lane_status(
    project: &YebanProjectV1,
    target: &AutomationTarget,
) -> OfflineLaneStatus {
    let sample_rate = project.audio_config.sample_rate.hz();
    match probe_subgraph(project, sample_rate) {
        Ok(probe) => {
            let mut source_nodes = probe.source_nodes;
            source_nodes.extend(probe.bus_source_nodes.iter().copied());
            let residual = yeban_render::automation::unsupported_lane_reason(
                project,
                target,
                &source_nodes,
                &probe.rendered_edges,
                &probe.nodes,
            );
            OfflineLaneStatus {
                supported: residual.is_none(),
                residual,
                error: None,
            }
        }
        Err(error) => OfflineLaneStatus {
            supported: false,
            residual: None,
            error: Some(error.to_string()),
        },
    }
}

/// `u64` 帧数 → `i64` 的饱和转换（`ClipSpan` 用 `i64`；上限远小于 `i64::MAX`）。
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

fn frames_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// 音轨上**可闻内容**的时间轴末端（没有内容时为 `None`）。
fn audible_end_tick(project: &YebanProjectV1, track: &TrackV3) -> Option<u64> {
    // ISS-MY4F0QWQ-4F0991: muted / solo-excluded tracks must not extend render duration.
    if track.mute || !project.track_is_audible(track.id) {
        return None;
    }
    let mut end: Option<u64> = None;
    for placement in track.clips.values() {
        if !project.placement_is_audible(placement) {
            continue;
        }
        let candidate = placement
            .start_tick
            .saturating_add(placement.duration_ticks);
        end = Some(end.map_or(candidate, |current| current.max(candidate)));
    }
    end
}

/// 一个音频片段摆放的**帧区间 + 左右增益**（tick→帧的换算已在构造时做完）。
use yeban_render::clip_source::{ClipPcm, ClipSpan};

/// 一个**已经解码（必要时已重采样）**的音频资产的共享载体。
#[derive(Debug)]
struct PreparedAsset {
    /// 交织 `f32` 样本（已经过编码器延迟裁剪与重采样）。
    samples: Arc<[f32]>,
    /// 素材原始声道数（决定声道布局映射）。
    source_channels: u16,
    /// 裁剪后进入渲染的帧数。
    frames: i64,
}

impl ClipPcm for PreparedAsset {
    fn samples(&self) -> &[f32] {
        &self.samples
    }

    fn source_channels(&self) -> u16 {
        self.source_channels
    }

    fn frames(&self) -> i64 {
        self.frames
    }
}

/// 音频片段源（复用 `yeban_render::clip_source::AudioClipSource` 唯一实现）。
type AudioClipSource = yeban_render::clip_source::AudioClipSource<PreparedAsset>;

/// 一条音轨的复合源：**MIDI 合成 ⊕ 音频片段**（固定顺序相加）。
#[allow(clippy::large_enum_variant)]
enum MidiSource {
    /// 单引擎源（无逐件链）。
    Plain(Box<EngineTrackSource>),
    /// 逐件分组源（有逐件链且本次渲染真的应用）。
    Lane(Box<LaneSplitSource>),
}

impl MidiSource {
    /// 已排程音符数（两形态同口径：分组源报各组与余量之和）。
    fn scheduled_notes(&self) -> usize {
        match self {
            Self::Plain(source) => source.scheduled_notes(),
            Self::Lane(source) => source.scheduled_notes(),
        }
    }

    /// 声部窃取计数句柄（两形态同口径）。
    fn steal_counter(&self) -> Arc<AtomicU64> {
        match self {
            Self::Plain(source) => source.steal_counter(),
            Self::Lane(source) => source.steal_counter(),
        }
    }
}

impl AudioSource for MidiSource {
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        match self {
            Self::Plain(source) => source.seek_to(frame),
            Self::Lane(source) => source.seek_to(frame),
        }
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：lane 键路由只落在分组源
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        match self {
            Self::Plain(_) => false,
            Self::Lane(source) => source.attach_lane_keys(routes),
        }
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        match self {
            Self::Plain(source) => source.render_block(context, out),
            Self::Lane(source) => source.render_block(context, out),
        }
    }
}

struct TrackSource {
    /// T-FIX-2020556：冻结烘焙 PCM（交错立体声）；`Some` 时替代全部内容源。
    frozen_pcm: Option<Arc<[f32]>>,
    /// 冻结轨的实时推子/可闻增益（`!audible` 或静音时为 `0.0`）。
    frozen_gain: f32,
    /// 冻结轨的实时静态声相增益（总线/压缩目标/声相自动化接管时为单位 `(1.0, 1.0)`）。
    frozen_pan: (f32, f32),
    midi: Option<MidiSource>,
    /// ⭐ ADR-0069：本轨的宿主插件音源（`Some` ⇒ `midi` 为空，插件胜出；
    plugin: Option<PluginTrackSource>,
    /// 本轨是否绑了 `TrackV3.sampler`（`kind` 命名用）。
    sampler_bound: bool,
    clips: Vec<AudioClipSource>,
    /// ⭐ 本轨的 `TrackVolume` 自动化；`None` = 恒等快路径（没有可求值点 / 曲线处处
    automation: Option<TrackGainAutomation>,
    /// ⭐ `#257`：本轨的 `TrackPan` 自动化；`None` = 恒等快路径（没有可求值点 /
    pan_automation: Option<TrackPanAutomation>,
}

/// ⭐ `#225`：**只读**的逐源峰值探针（包装一个 [`TrackSource`]）。
use yeban_render::clip_source::PeakTap;

impl TrackSource {
    /// 把音频片段的区间夹进母带长度（母带长度在构造之后才知道）。
    fn clamp_to(&mut self, frames: u64) {
        for clips in &mut self.clips {
            clips.clamp_to(frames);
        }
    }

    /// 源种类（响应 `sources[].kind`）。
    fn kind(&self) -> &'static str {
        if self.frozen_pcm.is_some() {
            return FROZEN_SOURCE_KIND;
        }
        let has_plugin = self
            .plugin
            .as_ref()
            .is_some_and(|plugin| plugin.scheduled_notes() > 0);
        let has_midi = self
            .midi
            .as_ref()
            .is_some_and(|midi| midi.scheduled_notes() > 0);
        let has_sampler = self.sampler_bound && has_midi;
        let has_audio = self.clips.iter().any(|clips| !clips.spans.is_empty());
        match (has_plugin, has_sampler, has_midi, has_audio) {
            (true, _, _, true) => PLUGIN_MIXED_SOURCE_KIND,
            (true, _, _, false) => PLUGIN_SOURCE_KIND,
            (false, true, _, true) => SAMPLER_MIXED_SOURCE_KIND,
            (false, true, _, false) => SAMPLER_SOURCE_KIND,
            (false, false, true, true) => MIXED_SOURCE_KIND,
            (false, false, true, false) => SOURCE_KIND,
            (false, false, false, true) => AUDIO_SOURCE_KIND,
            (false, false, false, false) => SILENT_SOURCE_KIND,
        }
    }
}

impl AudioSource for TrackSource {
    /// ⭐ 第五份报告 B-1：定位转发给三路子源（引擎源预滚追补跨点
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        if let Some(midi) = &mut self.midi {
            midi.seek_to(frame)?;
        }
        if let Some(plugin) = &mut self.plugin {
            plugin.seek_to(frame)?;
        }
        for clips in &mut self.clips {
            clips.seek_to(frame)?;
        }
        Ok(())
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：lane 键路由属于 MIDI 支
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        match &mut self.midi {
            Some(midi) => midi.attach_lane_keys(routes),
            None => false,
        }
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        if let Some(pcm) = &self.frozen_pcm {
            // 烘焙 PCM 为交错立体声；按绝对帧定位，越界静音，实时施加轨可闻门/增益/声相。
            let gain = self.frozen_gain;
            if gain != 0.0 {
                let (pan_l, pan_r) = self.frozen_pan;
                let unity = gain == 1.0 && pan_l == 1.0 && pan_r == 1.0;
                let gl = gain * pan_l;
                let gr = gain * pan_r;
                for frame in 0..context.frames {
                    let src = (context.first_frame as usize + frame) * 2;
                    let (left, right) = (
                        pcm.get(src).copied().unwrap_or(0.0),
                        pcm.get(src + 1).copied().unwrap_or(0.0),
                    );
                    let dst = frame * context.channels;
                    if unity {
                        if context.channels == 1 {
                            out[dst] += (left + right) * 0.5;
                        } else {
                            out[dst] += left;
                            if context.channels > 1 {
                                out[dst + 1] += right;
                            }
                        }
                    } else if context.channels == 1 {
                        out[dst] += (left * gl + right * gr) * 0.5;
                    } else {
                        out[dst] += left * gl;
                        if context.channels > 1 {
                            out[dst + 1] += right * gr;
                        }
                    }
                }
            }
        } else if let Some(midi) = &mut self.midi {
            midi.render_block(context, out)?;
        }
        if let Some(plugin) = &mut self.plugin {
            plugin.render_block(context, out)?;
        }
        for clips in &mut self.clips {
            clips.render_block(context, out)?;
        }
        if let Some(automation) = &mut self.pan_automation {
            automation.apply_pan_block(
                out,
                context.first_frame,
                context.frames,
                context.channels,
                pan_gains,
            );
        }
        if let Some(automation) = &mut self.automation {
            automation.apply_ratio_block(
                out,
                context.first_frame,
                context.frames,
                context.channels,
            );
        }
        Ok(())
    }
}

/// One inter-render cached SFZ preparation: parsed region table + decoded PCM + file fingerprint.
type FileMeta = (u64, Option<(u64, u32)>);
type DependencyMeta = Vec<(PathBuf, Option<FileMeta>)>;

#[derive(Clone)]
struct CachedSamplerPrepare {
    armed: ArmedSamplerTrack,
    samples: Vec<ArmedSfzSample>,
    sfz_text: Option<String>,
    dependency_meta: DependencyMeta,
}

type SfzPrepareCache = BTreeMap<String, CachedSamplerPrepare>;
static RENDER_SFZ_CACHE: OnceLock<Mutex<SfzPrepareCache>> = OnceLock::new();
#[cfg(test)]
static RENDER_SFZ_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static RENDER_SFZ_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);

fn sfz_cache() -> &'static Mutex<SfzPrepareCache> {
    RENDER_SFZ_CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn file_meta(path: &Path) -> Option<FileMeta> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()));
    Some((meta.len(), modified))
}

fn dependency_signature(
    resolved_sfz: &Path,
    samples: &[ArmedSfzSample],
    base_dir: &Path,
) -> DependencyMeta {
    let mut paths = vec![resolved_sfz.to_path_buf()];
    for (raw, _) in samples {
        let path = Path::new(raw);
        if path.is_absolute() {
            paths.push(path.to_path_buf());
        } else if let Some(rest) = raw.strip_prefix("sample=") {
            paths.push(base_dir.join(rest));
        } else {
            paths.push(base_dir.join(path));
        }
    }
    paths.sort();
    paths.dedup();
    paths
        .into_iter()
        .map(|p| {
            let meta = file_meta(&p);
            (p, meta)
        })
        .collect()
}

fn cache_entry_still_valid(entry: &CachedSamplerPrepare) -> bool {
    entry
        .dependency_meta
        .iter()
        .all(|(path, expected)| file_meta(path) == *expected)
}

/// ⭐ `#274`：一条采样器轨的**武装材料**（provider 交回；报告与读数用）。
#[derive(Clone)]
struct ArmedSamplerTrack {
    /// 本次装载的读数（与 `yeban_load_sfz` 工具同一份 `SfzLoad`）。
    load: sfz::SfzLoad,
    /// 解码成功的 `sample=` 原样字符串（读数用；`survey_sampler` 的 `decoded` 集合）。
    decoded: BTreeSet<String>,
}

/// ⭐ `#274` 的 **provider 实现**：解析路径 → 装载 SFZ（**一次**解析）→ 交出引擎需要的
#[allow(clippy::too_many_arguments)]
fn prepare_sampler_track(
    track: EntityId,
    raw: &str,
    project: &YebanProjectV1,
    project_path: &Path,
    render_sample_rate_hz: f32,
    store: &mut sfz::SampleStore,
    limits: sfz::SampleLimits,
    assets: &dyn AssetStore,
) -> Result<(ArmedSamplerTrack, Vec<ArmedSfzSample>, Option<String>), Fault> {
    let filter = sfz::DemandLoadFilter::from_project_track(project, track);
    let external_shift = project
        .tracks
        .get(&track)
        .and_then(|track| track.sampler.as_ref())
        .and_then(yeban_model::SamplerBinding::effective_octave_override)
        .unwrap_or(0);
    let embedded_key = project
        .embedded_samples
        .get(raw)
        .cloned()
        .unwrap_or_default();
    let cache_key = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}",
        raw,
        project_path.display(),
        render_sample_rate_hz.to_bits(),
        limits.max_files,
        limits.max_frames,
        external_shift,
        embedded_key,
        filter.cache_fingerprint(),
    );
    if let Ok(cache) = sfz_cache().lock()
        && let Some(entry) = cache.get(&cache_key)
        && cache_entry_still_valid(entry)
    {
        #[cfg(test)]
        RENDER_SFZ_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
        let mut armed = entry.armed.clone();
        armed.load.reused = true;
        return Ok((armed, entry.samples.clone(), entry.sfz_text.clone()));
    }
    #[cfg(test)]
    RENDER_SFZ_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    let prepared = prepare_sampler_track_uncached(
        raw,
        project,
        project_path,
        render_sample_rate_hz,
        store,
        limits,
        assets,
        &filter,
        external_shift,
    )?;
    let resolved_sfz = prepared.0.load.path.clone();
    let base_dir = resolved_sfz
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| {
            project_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default()
        });
    let dependency_meta = dependency_signature(&resolved_sfz, &prepared.1, &base_dir);
    if let Ok(mut cache) = sfz_cache().lock() {
        cache.insert(
            cache_key,
            CachedSamplerPrepare {
                armed: prepared.0.clone(),
                samples: prepared.1.clone(),
                sfz_text: prepared.2.clone(),
                dependency_meta,
            },
        );
    }
    Ok(prepared)
}

#[allow(clippy::too_many_arguments)]
fn prepare_sampler_track_uncached(
    raw: &str,
    project: &YebanProjectV1,
    project_path: &Path,
    render_sample_rate_hz: f32,
    store: &mut sfz::SampleStore,
    limits: sfz::SampleLimits,
    assets: &dyn AssetStore,
    filter: &sfz::DemandLoadFilter,
    external_shift: i32,
) -> Result<(ArmedSamplerTrack, Vec<ArmedSfzSample>, Option<String>), Fault> {
    let _ = filter;
    let sample_hz = render_sample_rate_hz;
    let (load, table, sfz_text) = if let Some(hash_text) = project.embedded_samples.get(raw) {
        let hash = AssetHash::parse(hash_text).map_err(|error| {
            render_failed(
                format!("内嵌采样器绑定 `{raw}` 的哈希 `{hash_text}` 非法: {error}"),
                serde_json::json!({
                    "reason": "samplerUnreadable",
                    "path": raw,
                }),
            )
        })?;
        let bytes = assets.asset(&hash).ok_or_else(|| {
            render_failed(
                format!(
                    "内嵌采样器定义文件 `{raw}` 的资产 `{hash}` 不在会话 CAS 池里（容器缺资产条目）"
                ),
                serde_json::json!({
                    "reason": "samplerUnreadable",
                    "path": raw,
                }),
            )
        })?;
        let text = String::from_utf8(bytes.to_vec()).map_err(|error| {
            render_failed(
                format!("内嵌采样器定义文件 `{raw}` 不是合法 UTF-8: {error}"),
                serde_json::json!({
                    "reason": "samplerUnreadable",
                    "path": raw,
                }),
            )
        })?;
        let (load, table) = sfz::load_with_embedded(
            text.clone(),
            hash_text.clone(),
            raw,
            &project.embedded_samples,
            assets,
            sample_hz,
            0,
            false,
            limits,
            Some(filter),
            external_shift,
        )
        .map_err(|fault| {
            let cause = fault.into_result().map_or_else(
                |error| serde_json::json!({ "code": error.code, "message": error.message }),
                |value| value["error"].clone(),
            );
            render_failed(
                format!(
                    "采样器定义文件读不到或解析不了: 内嵌文本 `{raw}` (工程里登记的是 `{raw}`)"
                ),
                serde_json::json!({
                    "reason": "samplerUnreadable",
                    "path": raw,
                    "embeddedHash": hash_text,
                    "cause": cause,
                }),
            )
        })?;
        (load, table, Some(text))
    } else {
        let resolved = resolve_sampler_path(raw, project_path)?;
        let mut cache = sfz::TrackSampleCache::with_limits(store, limits);
        let (load, table) = sfz::load_with(
            &resolved,
            sample_hz,
            0,
            false,
            &mut cache,
            Some(filter),
            &BTreeMap::new(),
            external_shift,
        )
        .map_err(|fault| {
            let cause = fault.into_result().map_or_else(
                |error| serde_json::json!({ "code": error.code, "message": error.message }),
                |value| value["error"].clone(),
            );
            render_failed(
                format!(
                    "采样器定义文件读不到或解析不了: {} (工程里登记的是 `{raw}`)",
                    resolved.display()
                ),
                serde_json::json!({
                    "reason": "samplerUnreadable",
                    "path": raw,
                    "resolvedPath": resolved.display().to_string(),
                    "cause": cause,
                }),
            )
        })?;
        (load, table, None)
    };
    let samples: Vec<ArmedSfzSample> = table
        .into_iter()
        .filter_map(|(raw_path, outcome)| {
            outcome.ok().map(|reading| {
                (
                    raw_path,
                    (
                        Arc::clone(&reading.pcm),
                        reading.channels,
                        reading.sample_hz,
                    ),
                )
            })
        })
        .collect();
    let decoded: BTreeSet<String> = samples.iter().map(|(path, _)| path.clone()).collect();
    Ok((ArmedSamplerTrack { load, decoded }, samples, sfz_text))
}

/// 按片段参数把已解码素材的**指定源区间**变成新 PCM（离线/控制线程一次性）。
///
/// **区间变换**（P0）：只变换 `[raw_start, raw_start + raw_len)` 这段源区间，
/// 使「同一长素材切成 N 段、各段不同 stretch」的开销从 `N × 整段` 降为 `Σ 各段`。
/// 输出 PCM 从区间头开始，调用方须把 `source_offset` 改为区间内偏移。
fn transformed_prepared(
    asset: &Arc<PreparedAsset>,
    transform: AudioClipTransform,
    sample_rate: u32,
    raw_start: usize,
    raw_len: usize,
) -> Result<Arc<PreparedAsset>, Fault> {
    if transform.is_identity() {
        return Ok(Arc::clone(asset));
    }
    let channels = usize::from(asset.source_channels);
    let total_frames = asset.samples.len().checked_div(channels).unwrap_or(0);
    let raw_start = raw_start.min(total_frames);
    let raw_end = raw_start.saturating_add(raw_len).min(total_frames);
    let start_sample = raw_start.saturating_mul(channels);
    let end_sample = raw_end.saturating_mul(channels).min(asset.samples.len());
    let region = &asset.samples[start_sample..end_sample];
    let samples = yeban_render::audio_clip_transform::render_transformed_pcm_ex(
        region,
        asset.source_channels,
        sample_rate,
        transform.stretch_ratio,
        transform.pitch_shift_cents,
        transform.reverse,
    )
    .map_err(|error| {
        render_failed(
            format!("音频片段弹性渲染失败: {error}"),
            serde_json::json!({
                "reason": "audioClipTransform",
                "stretchRatio": transform.stretch_ratio,
                "pitchShiftCents": transform.pitch_shift_cents,
                "sampleRate": sample_rate,
                "channels": asset.source_channels,
            }),
        )
    })?;
    let channels = usize::from(asset.source_channels);
    if channels == 0 || !samples.len().is_multiple_of(channels) {
        return Err(render_failed(
            "音频片段弹性渲染输出形状非法（不是声道数整数倍）",
            serde_json::json!({ "reason": "audioClipTransform" }),
        ));
    }
    let frames = i64::try_from(samples.len() / channels).map_err(|_| {
        render_failed(
            "音频片段弹性渲染输出帧数溢出 i64",
            serde_json::json!({ "reason": "audioClipTransform" }),
        )
    })?;
    Ok(Arc::new(PreparedAsset {
        samples: Arc::from(samples),
        source_channels: asset.source_channels,
        frames,
    }))
}

/// 解析（必要时解码 + 重采样）一个音频资产；结果按哈希缓存。
fn resolve_asset(
    hash: &AssetHash,
    project: &YebanProjectV1,
    assets: &dyn AssetStore,
    target_rate: u32,
    cache: &mut BTreeMap<AssetHash, Option<Arc<PreparedAsset>>>,
    reports: &mut BTreeMap<AssetHash, AudioAssetReport>,
) -> Result<Option<Arc<PreparedAsset>>, Fault> {
    if let Some(cached) = cache.get(hash) {
        if let Some(entry) = reports.get_mut(hash) {
            entry.clips = entry.clips.saturating_add(1);
        }
        return Ok(cached.clone());
    }
    let declared_in_index = project.assets.contains_key(hash);
    let sniffed = assets.asset(hash).map_or(
        clip_math::ContainerSniff::Unknown,
        clip_math::sniff_container,
    );
    let Some(bytes) = assets.asset(hash) else {
        if !declared_in_index {
            return Err(render_failed(
                "音频片段引用了一个既不在会话资产池里、工程资产索引里也不存在的资产 \
                 (悬空的 CAS 引用)",
                serde_json::json!({
                    "reason": "assetMissing",
                    "asset": hash.as_str(),
                    "declaredInIndex": false,
                    "hint": "容器形态下 assets/{sha256} 与工程 assets 索引必须同时存在; \
                             单独存在的哈希说明工程被改坏了",
                }),
            ));
        }
        reports.insert(
            hash.clone(),
            AudioAssetReport {
                hash: hash.as_str().to_owned(),
                bytes_present: false,
                declared_in_index: true,
                container: sniffed.name(),
                pcm_format: "unknown",
                source_channels: 0,
                source_sample_rate: 0,
                source_frames: 0,
                target_sample_rate: target_rate,
                resampled: false,
                channel_layout: "none",
                encoder_delay_frames: None,
                encoder_padding_frames: None,
                trimmed_frames: 0,
                rendered_frames: 0,
                bytes: 0,
                clips: 1,
            },
        );
        cache.insert(hash.clone(), None);
        return Ok(None);
    };
    let actual = AssetHash::of_bytes(bytes);
    if actual != *hash {
        return Err(render_failed(
            "会话资产池里的字节与它声明的 SHA-256 不符 (资产被篡改或串位)",
            serde_json::json!({
                "reason": "assetHashMismatch",
                "asset": hash.as_str(),
                "actual": actual.as_str(),
                "bytes": bytes.len(),
            }),
        ));
    }
    let decoded = yeban_decode::decode_bytes(bytes, &DecodeOptions::default())
        .map_err(|error| decode_fault(hash, &error))?;
    let source_channels = decoded.channels();
    let source_rate = decoded.sample_rate();
    let source_frames = decoded.frame_count();
    let facts = decoded.facts();
    let delay = facts.encoder_delay_frames;
    let padding = facts.encoder_padding_frames;
    let (from, to) = decoded.encoder_trim_span().ok_or_else(|| {
        render_failed(
            "音频资产的编码器延迟/填充把整段都裁掉了 (没有可渲染的样本)",
            serde_json::json!({
                "reason": "assetDecodeFailed",
                "asset": hash.as_str(),
                "sourceFrames": source_frames,
                "encoderDelayFrames": delay,
                "encoderPaddingFrames": padding,
            }),
        )
    })?;
    let retained_frames = to - from;
    let source_channels_usize = usize::from(source_channels);
    let trimmed = if from == 0 && to == source_frames {
        decoded.samples().to_vec()
    } else {
        let lo = usize::try_from(from)
            .unwrap_or(usize::MAX)
            .saturating_mul(source_channels_usize);
        let hi = usize::try_from(to)
            .unwrap_or(usize::MAX)
            .saturating_mul(source_channels_usize);
        decoded
            .samples()
            .get(lo..hi)
            .map_or_else(Vec::new, <[f32]>::to_vec)
    };
    let resampled = clip_math::needs_resample(source_rate, target_rate);
    let converted = resample_interleaved(&trimmed, source_channels, source_rate, target_rate)
        .map_err(|error| decode_fault(hash, &error))?;
    let frames = i64::try_from(converted.len() / source_channels_usize.max(1)).unwrap_or(i64::MAX);
    let pcm_format_name = pcm_format_name(decoded.pcm_format());
    let channel_layout = clip_math::channel_layout(source_channels, MASTER_CHANNELS);
    let layout_name = channel_layout.map_or("unsupported", clip_math::ChannelLayout::name);
    let prepared = Arc::new(PreparedAsset {
        samples: Arc::from(converted),
        source_channels,
        frames,
    });
    reports.insert(
        hash.clone(),
        AudioAssetReport {
            hash: hash.as_str().to_owned(),
            bytes_present: true,
            declared_in_index,
            container: sniffed.name(),
            pcm_format: pcm_format_name,
            source_channels,
            source_sample_rate: source_rate,
            source_frames,
            target_sample_rate: target_rate,
            resampled,
            channel_layout: layout_name,
            encoder_delay_frames: delay,
            encoder_padding_frames: padding,
            trimmed_frames: source_frames.saturating_sub(retained_frames),
            rendered_frames: u64::try_from(frames.max(0)).unwrap_or(0),
            bytes: bytes.len(),
            clips: 1,
        },
    );
    cache.insert(hash.clone(), Some(Arc::clone(&prepared)));
    Ok(Some(prepared))
}

/// `PcmFormat` → 稳定的短名（响应用）。
pub(crate) fn pcm_format_name(format: yeban_decode::PcmFormat) -> &'static str {
    use yeban_decode::PcmFormat as P;
    match format {
        P::U8 => "u8",
        P::U16 => "u16",
        P::U24 => "u24",
        P::U32 => "u32",
        P::S8 => "s8",
        P::S16 => "s16",
        P::S24 => "s24",
        P::S32 => "s32",
        P::F32 => "f32",
        P::F64 => "f64",
    }
}

/// `DecodeError` → 契约内的错误码 + 可自纠的载荷。
fn decode_fault(hash: &AssetHash, error: &DecodeError) -> Fault {
    let classification = decode_error_class(error);
    let data = serde_json::json!({
        "reason": "assetDecodeFailed",
        "asset": hash.as_str(),
        "decodeError": classification,
        "detail": error.to_string(),
        "specId": "MODEL-AST-007",
    });
    match error {
        DecodeError::Io(_) => Fault::io_error(
            format!("音频资产 {} 读取失败: {error}", hash.as_str()),
            data,
        ),
        _ => render_failed(
            format!("音频资产 {} 解码失败: {error}", hash.as_str()),
            data,
        ),
    }
}

/// `DecodeError` 的稳定分类名（响应用；不随 `Display` 的措辞漂移）。
pub(crate) fn decode_error_class(error: &DecodeError) -> &'static str {
    match error {
        DecodeError::Io(_) => "io",
        DecodeError::UnsupportedFormat => "unsupportedFormat",
        DecodeError::NoAudioTrack => "noAudioTrack",
        DecodeError::MissingCodecParameters => "missingCodecParameters",
        DecodeError::UnsupportedCodec { .. } => "unsupportedCodec",
        DecodeError::MissingSampleRate => "missingSampleRate",
        DecodeError::ResetRequired => "resetRequired",
        DecodeError::Malformed { .. } => "malformed",
        DecodeError::Budget(_) => "budget",
        DecodeError::InconsistentLayout { .. } => "inconsistentLayout",
        DecodeError::TooManyStreamChannels { .. } => "tooManyStreamChannels",
        DecodeError::EmptyStream => "emptyStream",
        DecodeError::DurationMismatch(_) => "durationMismatch",
        DecodeError::ResamplerConfiguration { .. } => "resamplerConfiguration",
        DecodeError::Resampling { .. } => "resampling",
        DecodeError::LengthContract(_) => "lengthContract",
    }
}

/// 解析 `TrackV3.sampler.path` 到一份**真的存在**的文件（⭐ `#221`，⭐ `#271` 补两档）。
pub(crate) fn resolve_sampler_path(raw: &str, project_path: &Path) -> Result<PathBuf, Fault> {
    use super::sample_roots::{library_root, repo_root};

    let candidate = Path::new(raw);
    let mut tried: Vec<PathBuf> = Vec::new();
    if candidate.is_absolute() {
        tried.push(candidate.to_path_buf());
    } else {
        if let Some(dir) = project_path.parent() {
            push_unique_candidate(&mut tried, dir.join(candidate));
        }
        let library_relative = candidate
            .strip_prefix("assets/samples")
            .unwrap_or(candidate);
        push_unique_candidate(&mut tried, library_root().join(library_relative));
        push_unique_candidate(&mut tried, repo_root().join(candidate));
        push_unique_candidate(&mut tried, candidate.to_path_buf());
    }
    for path in &tried {
        if path.is_file() {
            return Ok(path.clone());
        }
    }
    Err(render_failed(
        format!(
            "音轨绑定的采样器定义文件不存在: `{raw}`（试过 {}）",
            tried
                .iter()
                .map(|path| format!("{}", path.display()))
                .collect::<Vec<_>>()
                .join(" / ")
        ),
        serde_json::json!({
            "reason": "samplerUnreadable",
            "path": raw,
            "tried": tried
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>(),
            "hint": "`setTrackSampler` 只把路径当留痕字符串（不查存在性）; \
                     相对路径按 工程目录 ⇒ 采样库根 ⇒ 仓库根 ⇒ cwd 解析",
        }),
    ))
}

/// 按 `PathBuf` 逐字去重地追加一个候选（顺序 = 尝试顺序；与 app 的
fn push_unique_candidate(tried: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !tried.contains(&candidate) {
        tried.push(candidate);
    }
}

/// 由一条音轨构造音频源 + 报告，并把"没渲染的部分"登记进 `unsupported`。
#[allow(clippy::too_many_arguments)]
fn build_source(
    project: &YebanProjectV1,
    timbre: &EngineTimbre,
    track: &TrackV3,
    sample_rate: u32,
    _any_solo: bool,
    assets: &dyn AssetStore,
    cache: &mut BTreeMap<AssetHash, Option<Arc<PreparedAsset>>>,
    asset_reports: &mut BTreeMap<AssetHash, AudioAssetReport>,
    sampler_loads: &BTreeMap<EntityId, ArmedSamplerTrack>,
    sampler_steals: &mut BTreeMap<EntityId, Arc<AtomicU64>>,
    unsupported: &mut BTreeSet<&'static str>,
    counts: &mut BTreeMap<&'static str, u64>,
    pre_pan: bool,
    bus_source: bool,
) -> Result<SourceAssembly, Fault> {
    let audible = project.track_is_audible(track.id);
    let tempo = project.tempo();
    let pan_automation = TrackPanAutomation::new(project, track.id, sample_rate);
    let pan_identity = pan_automation.is_identity() || pre_pan;
    let source_pan = if bus_source || pre_pan {
        0.0
    } else if pan_identity {
        track.pan
    } else {
        0.0
    };
    let sampler_bound = track.sampler.is_some();
    let sampler_drops_instrument_params = sampler_bound
        && track.devices.iter().any(|device| {
            !device.bypassed
                && device.kind == yeban_model::DeviceKind::InternalInstrument
                && !device.params.is_empty()
        });
    let (hosted_plugin_index, hosted_effect_indices) =
        hosted_external_device_indices_for_chain(track);
    if track_has_unhandled_dsp_for_chain(track)
        || lane_chain_has_unhandled_dsp(track)
        || sampler_drops_instrument_params
    {
        note_unsupported(unsupported, counts, "deviceChainDsp");
    }
    if track.devices.iter().enumerate().any(|(index, device)| {
        !device.bypassed
            && matches!(
                device.kind,
                DeviceKind::ExternalInstrument | DeviceKind::ExternalEffect
            )
            && Some(index) != hosted_plugin_index
            && !hosted_effect_indices.contains(&index)
    }) {
        note_unsupported(unsupported, counts, "externalPlugins");
    }
    let mut effects: Vec<Box<dyn PluginInstance>> = Vec::new();
    for index in &hosted_effect_indices {
        let index = *index;
        let binding = track.devices[index]
            .plugin
            .as_ref()
            .expect("hosted_effect_indices 只指向带绑定的设备");
        yeban_plugin_host::Host::validate_plugin_path(&binding.path).map_err(|error| {
            render_failed(
                format!("效果器装载失败: {error}"),
                serde_json::json!({
                    "reason": "pluginEffectLoad",
                    "pluginPath": binding.path,
                    "pluginId": binding.class,
                }),
            )
        })?;
        let mut instance =
            yeban_plugin_host::Host::load_effect(&binding.path, binding.class.as_deref()).map_err(
                |error| {
                    render_failed(
                        format!("效果器装载失败: {error}"),
                        serde_json::json!({
                            "reason": "pluginEffectLoad",
                            "pluginPath": binding.path,
                            "pluginId": binding.class,
                        }),
                    )
                },
            )?;
        restore_binding_state(instance.as_mut(), binding, "pluginState")?;
        effects.push(instance);
    }
    let mut sampler_notes: Vec<(u64, u64, u8, u8)> = Vec::new();
    let mut copies_emitted: usize = 0;
    let mut fade_entries: Vec<(EntityId, ClipFadeInterval)> = Vec::new();
    for placement in track.clips.values() {
        if !project.placement_is_audible(placement) {
            continue;
        }
        let Some(clip) = project.clip_pool.get(&placement.clip_id) else {
            continue;
        };
        if !matches!(clip.content, ClipContent::Audio { .. }) {
            continue;
        }
        let offset = i64::from(placement.offset_samples.unwrap_or(0));
        let transform = clip.content.audio_transform().unwrap_or_default();
        if !transform.is_identity() && placement.loop_repeat().is_some() {
            continue;
        }
        let (base_start, base_end) = clip_math::clip_frame_span_with_tempo(
            placement.start_tick,
            placement.duration_ticks,
            PPQ,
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
        let end_tick = placement
            .start_tick
            .saturating_add(placement.duration_ticks.max(1));
        let fade_in_frames = placement.fade_in_ticks.map_or(0, |ticks| {
            math::frames_at_tick(
                placement.start_tick.saturating_add(ticks),
                PPQ,
                &tempo,
                sample_rate,
            )
            .saturating_sub(math::frames_at_tick(
                placement.start_tick,
                PPQ,
                &tempo,
                sample_rate,
            ))
        });
        // fade tick 与 placement 同在时间轴输出域，不随资产 stretch_ratio 缩放。
        let fade_in_frames = fade_in_frames.min(u64::try_from(end - start).unwrap_or(0));
        let fade_out_frames = placement.fade_out_ticks.map_or(0, |ticks| {
            math::frames_at_tick(end_tick, PPQ, &tempo, sample_rate).saturating_sub(
                math::frames_at_tick(end_tick.saturating_sub(ticks), PPQ, &tempo, sample_rate),
            )
        });
        let fade_out_frames = fade_out_frames.min(u64::try_from(end - start).unwrap_or(0));
        fade_entries.push((
            placement.id,
            ClipFadeInterval {
                start: u64::try_from(start).unwrap_or(0),
                end: u64::try_from(end).unwrap_or(0),
                fade_in_frames,
                fade_out_frames,
                explicit: placement.fade_in_ticks.is_some() || placement.fade_out_ticks.is_some(),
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
    let mut per_asset: BTreeMap<AudioTransformKey, (Arc<PreparedAsset>, Vec<ClipSpan>)> =
        BTreeMap::new();
    let mut transform_cache: BTreeMap<AudioTransformKey, Arc<PreparedAsset>> = BTreeMap::new();
    let mut clips_unrendered = 0u64;
    let mut missing_audio_assets: Vec<MissingAudioAsset> = Vec::new();
    let mut clips_gated = 0u64;
    let mut notes_silenced = 0u64;
    let mut notes_ratcheted = 0u64;
    let mut ratchet_pulses = 0u64;
    let mut audio_placements = 0u64;
    let mut end_tick = 0u64;
    for placement in track.clips.values() {
        if !project.placement_is_audible(placement) {
            continue;
        }
        let clip = project.clip_pool.get(&placement.clip_id).ok_or_else(|| {
            render_failed(
                "摆放引用了片段池里不存在的片段 (工程结构已失效)",
                serde_json::json!({
                    "placementId": placement.id.to_canonical_string(),
                    "clipId": placement.clip_id.to_canonical_string(),
                }),
            )
        })?;
        end_tick = end_tick.max(
            placement
                .start_tick
                .saturating_add(placement.duration_ticks),
        );
        let offset = i64::from(placement.offset_samples.unwrap_or(0));
        let shift = |frame: i64| frame.saturating_add(offset).max(0);
        match &clip.content {
            ClipContent::Midi { notes } => {
                for note in notes.values() {
                    if !note.triggers(project.rng_seed) {
                        notes_silenced = notes_silenced.saturating_add(1);
                        continue;
                    }
                    if note.syllable.is_some() || !note.phonemes.is_empty() {
                        note_unsupported(unsupported, counts, "noteLyrics");
                    }
                    let micro = i64::from(note.micro_timing_ticks.unwrap_or(0));
                    let ratchet = u64::from(
                        note.ratchet
                            .unwrap_or(RATCHET_MIN)
                            .clamp(RATCHET_MIN, RATCHET_MAX),
                    );
                    let remaining = yeban_model::loop_plan::MAX_MATERIALIZED_NOTE_COPIES
                        .saturating_sub(copies_emitted);
                    let batch = placement.note_copies_limited(
                        note.start_tick,
                        note.duration_ticks,
                        remaining,
                    );
                    if batch.omitted > 0 {
                        let projection =
                            yeban_model::song_overview::note_projection_report(project);
                        let causes = projection.causes();
                        let reason = if projection.loops_enabled
                            && projection.projected_notes > projection.projected_without_loops
                        {
                            "loopExpansionTooLarge"
                        } else {
                            "noteProjectionTooLarge"
                        };
                        return Err(render_failed(
                            projection.error_message(),
                            serde_json::json!({
                                "reason": reason,
                                "requested": projection.projected_notes,
                                "projectedNotes": projection.projected_notes,
                                "materializedNotes": copies_emitted.saturating_add(batch.copies.len()) as u64,
                                "limit": projection.cap,
                                "cap": projection.cap,
                                "loopEnabled": projection.loops_enabled,
                                "placementTiling": projection.placement_tiling,
                                "audibleMidiPlacements": projection.audible_midi_placements,
                                "loopEnabledPlacements": projection.loop_enabled_placements,
                                "maxClipPlacementReuse": projection.max_clip_placement_reuse,
                                "causes": causes,
                                "advice": projection.advice(),
                                "placementId": placement.id.to_canonical_string(),
                                "clipId": placement.clip_id.to_canonical_string(),
                                "noteId": note.id.to_canonical_string(),
                            }),
                        ));
                    }
                    copies_emitted = copies_emitted.saturating_add(batch.copies.len());
                    for (copy_start, copy_duration) in batch.copies {
                        if copy_start >= placement.duration_ticks {
                            continue;
                        }
                        let effective_dur = copy_duration;
                        if effective_dur == 0 {
                            continue;
                        }
                        let step = (effective_dur / ratchet).max(1);
                        if ratchet > 1 {
                            notes_ratcheted = notes_ratcheted.saturating_add(1);
                            ratchet_pulses = ratchet_pulses.saturating_add(ratchet);
                        }
                        let base_tick = placement.start_tick.saturating_add(copy_start);
                        for pulse in 0..ratchet {
                            if sampler_bound {
                                let (start, end) = math::note_frame_span_with_tempo(
                                    base_tick.saturating_add(pulse.saturating_mul(step)),
                                    step,
                                    micro,
                                    PPQ,
                                    &tempo,
                                    sample_rate,
                                );
                                let origin = u64::try_from(shift(start)).unwrap_or(0);
                                let span = u64::try_from((end - start).max(1)).unwrap_or(1);
                                sampler_notes.push((origin, span, note.pitch, note.velocity));
                            }
                        }
                        let shifted_micro = u64::try_from(micro.max(0)).unwrap_or(0);
                        end_tick = end_tick.max(
                            placement
                                .start_tick
                                .saturating_add(copy_start)
                                .saturating_add(shifted_micro)
                                .saturating_add(effective_dur),
                        );
                    }
                }
            }
            ClipContent::Audio { asset, gain_db, .. } => {
                // Parity with yeban-app/src/audio_clip.rs: when a placement belongs to a take group,
                // render the active comped segments instead of only the host placement's clip_id.
                if project.take_groups.contains_key(&placement.id) {
                    let placement_start_frames =
                        math::frames_at_tick(placement.start_tick, PPQ, &tempo, sample_rate);
                    let source_start_raw =
                        i64::try_from(placement.source_start_samples.unwrap_or(0))
                            .unwrap_or(i64::MAX)
                            .max(0);
                    let fade_window = fade_by_placement.get(&placement.id).map(Arc::clone);
                    let track_db = if bus_source
                        || track_volume_automation_overrides_static(project, track.id)
                    {
                        0.0
                    } else {
                        track.volume_db
                    };
                    let (left, right) = centered_pan_gains(source_pan, pan_gains);
                    for segment in project.rendered_placement_segments(placement) {
                        let Some(seg_clip) = project.clip_pool.get(&segment.clip_id) else {
                            continue;
                        };
                        let ClipContent::Audio {
                            asset: seg_asset,
                            gain_db: seg_gain_db,
                            ..
                        } = &seg_clip.content
                        else {
                            continue;
                        };
                        let Some(combined_db) =
                            clip_math::combined_gain_db(*seg_gain_db, track_db, audible)
                        else {
                            clips_gated = clips_gated.saturating_add(1);
                            continue;
                        };
                        let seg_gain = db_to_linear(combined_db);
                        let clip_pan = seg_clip
                            .content
                            .audio_mix()
                            .map_or(0.0, |m| m.pan)
                            .clamp(-1.0, 1.0);
                        let (clip_l, clip_r) = centered_pan_gains(clip_pan, pan_gains);
                        let (gain_l, gain_r) =
                            (seg_gain * left * clip_l, seg_gain * right * clip_r);
                        let Some(prepared) = resolve_asset(
                            seg_asset,
                            project,
                            assets,
                            sample_rate,
                            cache,
                            asset_reports,
                        )?
                        else {
                            clips_unrendered = clips_unrendered.saturating_add(1);
                            missing_audio_assets.push(MissingAudioAsset {
                                node: track.id,
                                track: track.name.clone(),
                                hash: seg_asset.as_str().to_owned(),
                                clip_id: segment.clip_id,
                                placement_id: placement.id,
                                original_path: project
                                    .assets
                                    .get(seg_asset)
                                    .map(|m| m.original_path.clone())
                                    .unwrap_or_default(),
                            });
                            continue;
                        };
                        let seg_start_frames =
                            math::frames_at_tick(segment.start_tick, PPQ, &tempo, sample_rate);
                        let seg_end_frames =
                            math::frames_at_tick(segment.end_tick, PPQ, &tempo, sample_rate);
                        let seg_len = seg_end_frames.saturating_sub(seg_start_frames);
                        if seg_len == 0 {
                            continue;
                        }
                        let seg_source_offset = source_start_raw.saturating_add(frames_i64(
                            seg_start_frames.saturating_sub(placement_start_frames),
                        ));
                        let transform = seg_clip.content.audio_transform().unwrap_or_default();
                        let raw_region_len = if transform.stretch_ratio == 1.0 {
                            frames_i64(seg_len)
                        } else {
                            let v = (seg_len as f64 / f64::from(transform.stretch_ratio)).ceil();
                            if !v.is_finite() || v <= 0.0 {
                                1
                            } else {
                                v as i64
                            }
                        }
                        .max(1)
                        .min(prepared.frames.saturating_sub(seg_source_offset).max(1));
                        let key = (
                            seg_asset.clone(),
                            transform.stretch_ratio.to_bits(),
                            transform.pitch_shift_cents.to_bits(),
                            seg_source_offset,
                            raw_region_len,
                            transform.reverse,
                        );
                        let transformed = match transform_cache.get(&key) {
                            Some(a) => Arc::clone(a),
                            None => {
                                let t = transformed_prepared(
                                    &prepared,
                                    transform,
                                    sample_rate,
                                    usize::try_from(seg_source_offset).unwrap_or(usize::MAX),
                                    usize::try_from(raw_region_len).unwrap_or(usize::MAX),
                                )?;
                                transform_cache.insert(key.clone(), Arc::clone(&t));
                                t
                            }
                        };
                        let src_off = if transform.is_identity() {
                            seg_source_offset
                        } else {
                            0
                        };
                        let entry = per_asset
                            .entry(key)
                            .or_insert_with(|| (Arc::clone(&transformed), Vec::new()));
                        entry.1.push(ClipSpan {
                            start: shift(frames_i64(seg_start_frames)),
                            end: shift(frames_i64(seg_end_frames)),
                            source_offset: src_off,
                            gain_l,
                            gain_r,
                            fade_window: fade_window.clone(),
                        });
                    }
                    audio_placements = audio_placements.saturating_add(1);
                    continue;
                }
                let transform = clip.content.audio_transform().unwrap_or_default();
                if !transform.is_identity() && placement.loop_repeat().is_some() {
                    return Err(render_failed(
                        "音频片段开启了循环，同时带非恒等弹性参数；当前实现无法保证 \
                         循环遍与遍的无缝与源偏移正确，拒绝静默二选一",
                        serde_json::json!({
                            "reason": "audioClipTransformOnLoop",
                            "placementId": placement.id.to_canonical_string(),
                            "clipId": placement.clip_id.to_canonical_string(),
                            "stretchRatio": transform.stretch_ratio,
                            "pitchShiftCents": transform.pitch_shift_cents,
                        }),
                    ));
                }
                let track_db =
                    if bus_source || track_volume_automation_overrides_static(project, track.id) {
                        0.0
                    } else {
                        track.volume_db
                    };
                let Some(combined_db) = clip_math::combined_gain_db(*gain_db, track_db, audible)
                else {
                    clips_gated = clips_gated.saturating_add(1);
                    continue;
                };
                let gain = db_to_linear(combined_db);
                // 与 CLI/引擎一致走连续中心恒等规则，pan != 0 时两侧逐位相同；
                // 并叠加音频片段自身 pan（P1-1：pan == 0 时乘 (1,1) 逐位透明）。
                let clip_pan = clip
                    .content
                    .audio_mix()
                    .map_or(0.0, |m| m.pan)
                    .clamp(-1.0, 1.0);
                let (clip_l, clip_r) = centered_pan_gains(clip_pan, pan_gains);
                let (left, right) = centered_pan_gains(source_pan, pan_gains);
                let (gain_l, gain_r) = (gain * left * clip_l, gain * right * clip_r);
                let Some(prepared) =
                    resolve_asset(asset, project, assets, sample_rate, cache, asset_reports)?
                else {
                    note_unsupported(unsupported, counts, "audioClips");
                    clips_unrendered = clips_unrendered.saturating_add(1);
                    missing_audio_assets.push(MissingAudioAsset {
                        node: track.id,
                        track: track.name.clone(),
                        hash: asset.as_str().to_owned(),
                        clip_id: placement.clip_id,
                        placement_id: placement.id,
                        original_path: project
                            .assets
                            .get(asset)
                            .map(|metadata| metadata.original_path.clone())
                            .unwrap_or_default(),
                    });
                    continue;
                };
                let Some(_layout) =
                    clip_math::channel_layout(prepared.source_channels, MASTER_CHANNELS)
                else {
                    return Err(render_failed(
                        "音频素材的声道数无法映射到立体声母线 (不做丢声道的静默降混)",
                        serde_json::json!({
                            "reason": "assetChannelLayout",
                            "asset": asset.as_str(),
                            "sourceChannels": prepared.source_channels,
                            "targetChannels": MASTER_CHANNELS,
                            "supported": [1, MASTER_CHANNELS],
                        }),
                    ));
                };
                let fade_window = fade_by_placement.get(&placement.id).map(Arc::clone);
                let source_start_raw = i64::try_from(placement.source_start_samples.unwrap_or(0))
                    .unwrap_or(i64::MAX)
                    .max(0);
                let source_start = scale_clip_frames(source_start_raw, transform.stretch_ratio);
                let (base_start, base_end) = clip_math::clip_frame_span_with_tempo(
                    placement.start_tick,
                    placement.duration_ticks,
                    PPQ,
                    &tempo,
                    sample_rate,
                );
                let base_frames = base_end.saturating_sub(base_start);
                let base_end = base_start
                    .saturating_add(scale_clip_frames(base_frames, transform.stretch_ratio));
                let (base_start, base_end) = (shift(base_start), shift(base_end));
                // P0 区间变换：反推本摆放引用的原始源帧数（变换后时长 ÷ stretch，向上取整）。
                let (raw_region_start, raw_region_len) = if transform.is_identity() {
                    (source_start_raw, base_frames)
                } else {
                    let needed = if transform.stretch_ratio == 1.0 {
                        base_frames
                    } else {
                        let v = (base_frames as f64 / f64::from(transform.stretch_ratio)).ceil();
                        if !v.is_finite() || v <= 0.0 {
                            1
                        } else {
                            v as i64
                        }
                    }
                    .max(1)
                    .min(prepared.frames.saturating_sub(source_start_raw).max(1));
                    (source_start_raw, needed)
                };
                let key = (
                    asset.clone(),
                    transform.stretch_ratio.to_bits(),
                    transform.pitch_shift_cents.to_bits(),
                    raw_region_start,
                    raw_region_len,
                    transform.reverse,
                );
                let transformed = match transform_cache.get(&key) {
                    Some(asset) => Arc::clone(asset),
                    None => {
                        let transformed = transformed_prepared(
                            &prepared,
                            transform,
                            sample_rate,
                            usize::try_from(raw_region_start).unwrap_or(usize::MAX),
                            usize::try_from(raw_region_len).unwrap_or(usize::MAX),
                        )?;
                        transform_cache.insert(key.clone(), Arc::clone(&transformed));
                        transformed
                    }
                };
                // 区间变换后 PCM 从区间头开始 → 区间内读取偏移归零；恒等时保留原偏移。
                let source_in_region = if transform.is_identity() {
                    source_start
                } else {
                    0
                };
                let entry = per_asset
                    .entry(key)
                    .or_insert_with(|| (Arc::clone(&transformed), Vec::new()));
                if let Some(repeat) = placement.loop_repeat() {
                    let base_start_frames =
                        math::frames_at_tick(placement.start_tick, PPQ, &tempo, sample_rate);
                    let region_start_frames = math::frames_at_tick(
                        placement.start_tick.saturating_add(repeat.start_tick),
                        PPQ,
                        &tempo,
                        sample_rate,
                    );
                    let region_end_frames = math::frames_at_tick(
                        placement.start_tick.saturating_add(repeat.end_tick),
                        PPQ,
                        &tempo,
                        sample_rate,
                    );
                    let period_frames = region_end_frames.saturating_sub(region_start_frames);
                    let base_end_frames = math::frames_at_tick(
                        placement
                            .start_tick
                            .saturating_add(placement.duration_ticks),
                        PPQ,
                        &tempo,
                        sample_rate,
                    );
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
                                start: shift(frames_i64(base_start_frames)),
                                end: shift(frames_i64(region_start_frames)),
                                source_offset: source_start,
                                gain_l,
                                gain_r,
                                fade_window: fade_window.clone(),
                            });
                        }
                        let source_offset = source_start.saturating_add(frames_i64(
                            region_start_frames.saturating_sub(base_start_frames),
                        ));
                        let mut iteration = 0u64;
                        loop {
                            let start = region_start_frames
                                .saturating_add(iteration.saturating_mul(period_frames));
                            if start >= base_end_frames || iteration >= repeat.iterations {
                                break;
                            }
                            let end = start.saturating_add(period_frames).min(base_end_frames);
                            entry.1.push(ClipSpan {
                                start: shift(frames_i64(start)),
                                end: shift(frames_i64(end)),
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
                        source_offset: source_in_region,
                        gain_l,
                        gain_r,
                        fade_window: fade_window.clone(),
                    });
                }
                audio_placements = audio_placements.saturating_add(1);
            }
        }
    }
    let audio_clips = audio_placements;
    let clips: Vec<AudioClipSource> = per_asset
        .into_iter()
        .map(|(_, (asset, spans))| {
            let layout = clip_math::channel_layout(asset.source_channels, MASTER_CHANNELS)
                .unwrap_or(clip_math::ChannelLayout::MonoToAll);
            AudioClipSource::new(asset, layout, spans)
        })
        .collect();
    let sampler_report = match &track.sampler {
        None => None,
        Some(binding) => {
            let armed = sampler_loads.get(&track.id).ok_or_else(|| {
                render_failed(
                    format!(
                        "采样器轨没有武装记录: {} —— provider 必须为每条 `sfz_pending` 返回输入",
                        track.id.to_canonical_string()
                    ),
                    serde_json::json!({ "reason": "engineSource" }),
                )
            })?;
            let summary = timbre.armed_sfz(track.id).ok_or_else(|| {
                render_failed(
                    format!(
                        "采样器轨没有摊平表: {} —— `with_sfz` 没有注入该轨",
                        track.id.to_canonical_string()
                    ),
                    serde_json::json!({ "reason": "engineSource" }),
                )
            })?;
            let survey = armed
                .load
                .with_instrument(|instrument| {
                    sfz::survey_sampler(instrument, &sampler_notes, &armed.decoded)
                })
                .unwrap_or_default();
            let sampler_runs = hosted_plugin_index.is_none();
            if sampler_runs && survey.notes_with_amplitude_cc > 0 {
                note_unsupported(unsupported, counts, "sfzAmplitude");
            }
            Some(SamplerReport {
                path: binding.path.clone(),
                resolved_path: summary.resolved_path.display().to_string(),
                regions: summary.regions,
                silent_regions: summary.silent_regions,
                skipped_regions: armed.load.skipped_regions,
                notes: u64::try_from(timbre.scheduled_notes(track.id)).unwrap_or(u64::MAX),
                notes_unmatched: survey.notes_unmatched,
                notes_using_file_sample: survey.notes_using_file_sample,
                notes_without_sample: survey.notes_without_sample,
                notes_using_builtin_silence: survey.notes_using_builtin_silence,
                notes_looping: survey.notes_looping,
                sample_sources: armed.load.sample_sources.clone(),
                sample_failures: armed.load.sample_failures.clone(),
                sample_frames_loaded: armed.load.sample_frames_loaded,
                sample_reads_truncated: armed.load.sample_reads_truncated,
                sample_truncation: armed.load.sample_truncation,
                budget_silent_regions: armed.load.budget_silent_regions,
                budget: armed.load.limits,
                regions_with_envelope: survey.regions_with_envelope,
                decoded_samples: summary.samples,
                missing_sample_paths: armed.load.not_found_sample_paths(),
                not_loaded_sample_paths: armed.load.not_loaded_sample_paths(),
                unreadable_unsupported: armed.load.unreadable_counts().0,
                unreadable_other: armed.load.unreadable_counts().1,
                parser_warnings: armed
                    .load
                    .parser_warnings
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                escaped_sample_paths: armed.load.escaped_sample_paths(),
                unreadable_escape: armed.load.unreadable_escape_count(),
                voice_steals: 0,
                cc_gate_census: armed.load.cc_census.clone(),
            })
        }
    };
    let plugin = if !audible {
        None
    } else {
        match hosted_plugin_index {
            Some(index) => {
                let binding = track.devices[index]
                    .plugin
                    .as_ref()
                    .expect("hosted_plugin_index 只指向带绑定的设备");
                yeban_plugin_host::Host::validate_plugin_path(&binding.path).map_err(|error| {
                    render_failed(
                        format!("插件装载失败: {error}"),
                        serde_json::json!({
                            "reason": "pluginLoad",
                            "pluginPath": binding.path,
                            "pluginId": binding.class,
                        }),
                    )
                })?;
                let mut instance =
                    yeban_plugin_host::Host::load(&binding.path, binding.class.as_deref())
                        .map_err(|error| {
                            render_failed(
                                format!("插件装载失败: {error}"),
                                serde_json::json!({
                                    "reason": "pluginLoad",
                                    "pluginPath": binding.path,
                                    "pluginId": binding.class,
                                }),
                            )
                        })?;
                restore_binding_state(instance.as_mut(), binding, "pluginState")?;
                let (engine_l, engine_r) = centered_pan_gains(source_pan, pan_gains);
                Some(
                    PluginTrackSource::new(
                        instance,
                        track.id,
                        timbre.schedule(track.id),
                        f64::from(sample_rate),
                        8192,
                        (engine_l, engine_r),
                    )
                    .map_err(|error| {
                        render_failed(
                            format!("插件激活失败: {error}"),
                            serde_json::json!({
                                "reason": "pluginActivate",
                                "pluginPath": binding.path,
                                "pluginId": binding.class,
                            }),
                        )
                    })?
                    .with_cc(project, sample_rate),
                )
            }
            None => None,
        }
    };
    let mut lane_applied = 0usize;
    // T-FIX-2020815: an inaudible (muted / solo-excluded) track must not
    // sound through its MIDI source either; audio clips and hosted
    // plugins are already gated on audibility; MIDI was the leak.
    let midi = if !audible
        || plugin.is_some()
        || (timbre.scheduled_notes(track.id) == 0 && !timbre.has_cc_trigger_regions(track.id))
    {
        None
    } else {
        let (engine_l, engine_r) = centered_pan_gains(source_pan, pan_gains);
        let engine_failed = |error: EngineSourceError| {
            render_failed(
                format!("引擎音源装配失败: {error}"),
                serde_json::json!({
                    "reason": "engineSource",
                    "cause": error.message(),
                    "hint": format!(
                        "轨道 {} 的引擎源装配失败（快照已投影成功时这一条不应出现）",
                        track.id.to_canonical_string()
                    ),
                }),
            )
        };
        if track.lane_chains.is_empty() {
            Some(MidiSource::Plain(Box::new(
                timbre
                    .track_source(track.id)
                    .map_err(engine_failed)?
                    .with_pan((engine_l, engine_r))
                    .with_cc(project)
                    .with_instrument_automation(project),
            )))
        } else {
            let lane = timbre
                .lane_track_source(track.id, &track.lane_chains, project.bpm)
                .map_err(engine_failed)?
                .with_pan((engine_l, engine_r))
                .with_cc(project)
                .with_instrument_automation(project);
            lane_applied = track.lane_chains.len();
            Some(MidiSource::Lane(Box::new(lane)))
        }
    };
    if sampler_bound && let Some(counter) = midi.as_ref().map(MidiSource::steal_counter) {
        sampler_steals.insert(track.id, counter);
    }
    let automation = TrackGainAutomation::new(project, track.id, sample_rate);
    let source = TrackSource {
        frozen_pcm: None,
        frozen_gain: 1.0,
        frozen_pan: (1.0, 1.0),
        midi,
        plugin,
        sampler_bound,
        clips,
        automation: (!automation.is_identity() && !bus_source).then_some(automation),
        pan_automation: (!pan_identity && !bus_source).then_some(pan_automation),
    };
    let report = SourceReport {
        node: track.id,
        track: track.name.clone(),
        kind: source.kind(),
        audible,
        notes: source
            .plugin
            .as_ref()
            .map(|plugin| plugin.scheduled_notes())
            .or_else(|| source.midi.as_ref().map(|midi| midi.scheduled_notes()))
            .map(|count| u64::try_from(count).unwrap_or(u64::MAX))
            .unwrap_or(0),
        audio_clips,
        audio_clips_unrendered: clips_unrendered,
        audio_clips_gated: clips_gated,
        missing_audio_assets,
        notes_silenced,
        notes_ratcheted,
        ratchet_pulses,
        end_tick,
        peak: 0.0,
        sampler: sampler_report,
    };
    Ok((source, effects, report, lane_applied))
}

/// 等功率（−3 dB）声相增益：`θ = (pan + 1) * π/4`，`(cos θ, sin θ)`。
pub(super) fn pan_gains(pan: f32) -> (f32, f32) {
    let clamped = pan.clamp(-1.0, 1.0);
    let angle = (clamped + 1.0) * core::f32::consts::FRAC_PI_4;
    (libm::cosf(angle), libm::sinf(angle))
}

/// 登记一条"明确没渲染"的部分（键 + 出现次数）。
fn note_unsupported(
    unsupported: &mut BTreeSet<&'static str>,
    counts: &mut BTreeMap<&'static str, u64>,
    key: &'static str,
) {
    debug_assert!(
        KNOWN_UNSUPPORTED_KEYS.contains(&key),
        "`{key}` 不在 KNOWN_UNSUPPORTED_KEYS 里: 先登记清单, 再登记这条读数"
    );
    unsupported.insert(key);
    let counter = counts.entry(key).or_insert(0);
    *counter = counter.saturating_add(1);
}

/// `[u8; 32]` → 64 位小写十六进制。
fn hex(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// `RENDER_FAILED` 的简写（带结构化原因，便于调用方自纠）。
fn render_failed(message: impl Into<String>, data: Value) -> Fault {
    Fault::render_failed(message, data)
}

/// ⭐ T-FIX-345：把工程里保存的插件状态恢复到**刚装载**的实例。
fn restore_binding_state(
    instance: &mut dyn PluginInstance,
    binding: &PluginBinding,
    reason: &'static str,
) -> Result<(), Fault> {
    if binding.state.is_empty() {
        return Ok(());
    }
    let state = PluginState::decode(&binding.state).map_err(|error| {
        render_failed(
            format!("插件状态损坏，拒绝按默认状态渲染: {error}"),
            serde_json::json!({
                "reason": reason,
                "pluginPath": binding.path,
                "pluginId": binding.class,
            }),
        )
    })?;
    instance.restore_state(&state).map_err(|error| {
        render_failed(
            format!("插件状态恢复失败，拒绝按默认状态渲染: {error}"),
            serde_json::json!({
                "reason": reason,
                "pluginPath": binding.path,
                "pluginId": binding.class,
            }),
        )
    })
}

/// `tailSeconds` 换算成尾巴帧数（唯一换算点：校验、预检与真渲染共用）。
fn tail_frames_for(tail_seconds_bits: Option<u64>, sample_rate: u32) -> u64 {
    tail_seconds_bits
        .map(f64::from_bits)
        .map_or(0, |secs| (secs * f64::from(sample_rate)).round() as u64)
}

/// 实际超出工程内容末端的尾长与来源（回执 `effectiveTailSeconds` /
/// `effectiveTailSource`）：无隐式尾；部分区间渲染由 `renderRange` 表达。
fn effective_tail_summary(
    duration_source: &'static str,
    base_frames: u64,
    tail_frames: u64,
    natural_last_note_frames: u64,
    sample_rate: u32,
    has_render_range: bool,
) -> (f64, &'static str) {
    if has_render_range || sample_rate == 0 {
        return (0.0, "none");
    }
    let extra_frames = base_frames
        .saturating_add(tail_frames)
        .saturating_sub(natural_last_note_frames);
    if extra_frames == 0 {
        return (0.0, "none");
    }
    let base_extra = base_frames.saturating_sub(natural_last_note_frames) > 0;
    let source = if tail_frames > 0 {
        if base_extra {
            if duration_source.starts_with("project.exportEnd") {
                "project.exportEnd+request.tailSeconds"
            } else if duration_source.starts_with("request.") {
                "request.duration+request.tailSeconds"
            } else {
                "request.tailSeconds"
            }
        } else {
            "request.tailSeconds"
        }
    } else if base_extra {
        duration_source
    } else {
        "none"
    };
    (extra_frames as f64 / f64::from(sample_rate), source)
}

/// 单次渲染的帧数上限闸门（⭐ `#252`：**显式帧数**与**工程末端推导**共用这一处）。
/// 上限按**输出总帧数**计：主渲染帧数 + `tailSeconds` 尾巴帧数，尾巴不得绕过上限。
fn frame_ceiling(base_frames: u64, tail_frames: u64) -> Result<(), Fault> {
    let frames = base_frames.saturating_add(tail_frames);
    if frames > MAX_RENDER_FRAMES {
        return Err(render_failed(
            "渲染帧数超出单次上限 (1 小时 @ 48 kHz)",
            serde_json::json!({
                "frames": frames,
                "baseFrames": base_frames,
                "tailFrames": tail_frames,
                "maxFrames": MAX_RENDER_FRAMES,
                "hint": "上限按实际输出总帧数计：区间渲染按 startTick/endTick 的区间帧数加 tailSeconds，全程渲染按主渲染帧数加 tailSeconds。若工程末端被远端 placement 拉长，可用 startTick/endTick 只渲染目标区间，或用显式 frames/durationSeconds 限定长度，或减小 tailSeconds，使总帧数不超过 maxFrames",
            }),
        ));
    }
    Ok(())
}

/// [`RenderError`] → `RENDER_FAILED`。
fn render_error(context: &str, error: &RenderError) -> Fault {
    render_failed(
        format!("{context}: {error}"),
        serde_json::json!({
            "renderError": format!("{error:?}"),
            "context": context,
            "specId": "ROAD-M4-004",
        }),
    )
}

/// 音频资产 + 弹性参数位型 + 源区间 + 倒放标志：离线渲染缓存键。
/// 第 4/5 元是**变换前原始素材**的起点与长度（帧）；区间变换（P0）据此只变换
/// 每条摆放实际引用的那段源区间，而非整段素材。相同区间+变换才共享缓存。
type AudioTransformKey = (AssetHash, u32, u32, i64, i64, bool);

#[cfg(test)]
mod nyquist_warning_tests {
    use super::pitch_exceeds_nyquist_warning;
    use serde_json::Value;
    use std::collections::BTreeMap;
    use yeban_model::music::MidiNote;
    use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TrackKind, TrackV3};
    use yeban_model::{EntityId, YebanProjectV1};

    fn fixture(muted: bool, velocity: u8, bend: i16) -> YebanProjectV1 {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let note_id = EntityId::new();
        let mut note = MidiNote::new(note_id, 0, 127, 480);
        note.velocity = velocity;
        note.pitch_bend_curve = vec![(0, bend)];
        let mut notes = BTreeMap::new();
        notes.insert(note_id, note);
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "high".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: "Lead".to_owned(),
            kind: TrackKind::Midi,
            mute: muted,
            ..TrackV3::default()
        };
        let placement_id = EntityId::new();
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 480,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        project
    }

    #[test]
    fn inaudible_or_silent_notes_do_not_trigger_aliasing_warning() {
        let audible = pitch_exceeds_nyquist_warning(&fixture(false, 96, 2400), 44_100, &[]);
        assert!(
            audible
                .as_ref()
                .and_then(|w| w.get("code"))
                .is_some_and(|code| code == "pitchExceedsNyquist"),
            "可闻高音+大弯音必须告警: {audible:?}"
        );
        let muted = pitch_exceeds_nyquist_warning(&fixture(true, 96, 2400), 44_100, &[]);
        assert!(muted.is_none(), "静音轨不得触发混叠告警: {muted:?}");
        let silent = pitch_exceeds_nyquist_warning(&fixture(false, 0, 2400), 44_100, &[]);
        assert!(silent.is_none(), "零力度音符不得触发混叠告警: {silent:?}");
        let _ = Value::Null;
    }
}

#[cfg(test)]
mod unrouted_warning_tests {
    use super::unrouted_tracks_warning;
    use yeban_model::project::{ClipPlacement, TrackKind, TrackV3};
    use yeban_model::{EntityId, YebanProjectV1};

    fn fixture(mute: bool, placement_muted: bool) -> YebanProjectV1 {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let mut track = TrackV3 {
            id: track_id,
            name: "Unrouted".to_owned(),
            kind: TrackKind::Midi,
            mute,
            ..TrackV3::default()
        };
        let placement_id = EntityId::new();
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id: EntityId::new(),
                muted: placement_muted,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        project
    }

    #[test]
    fn muted_unrouted_track_does_not_warn() {
        assert!(unrouted_tracks_warning(&fixture(true, false), &[]).is_none());
        assert!(
            unrouted_tracks_warning(&fixture(false, true), &[]).is_none(),
            "全部摆放静音的轨不产生可闻内容，不得报未路由警告"
        );
        assert!(unrouted_tracks_warning(&fixture(false, false), &[]).is_some());
    }
}

#[cfg(test)]
mod drum_untriggered_notes_tests {
    use super::drum_untriggered_notes_warning;
    use std::collections::BTreeMap;
    use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TrackKind, TrackV3};
    use yeban_model::{EntityId, MidiNote, YebanProjectV1};

    fn fixture(notes: &[(u8, u64)]) -> (YebanProjectV1, EntityId) {
        let mut project = yeban_model::samples::default_project();
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut note_map = BTreeMap::new();
        for (pitch, start) in notes {
            let id = EntityId::new();
            note_map.insert(id, MidiNote::new(id, *start, *pitch, 120));
        }
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "Drums".to_owned(),
                content: ClipContent::Midi { notes: note_map },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: "Drum Track".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        track
            .devices
            .push(yeban_model::drums::default_drum_device(EntityId::new()));
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        (project, track_id)
    }

    #[test]
    fn unmapped_note_pitches_warn_and_mapped_ones_do_not() {
        let (project, track_id) = fixture(&[(36, 0), (60, 120)]);
        let warning = drum_untriggered_notes_warning(&project, &[track_id])
            .expect("C4 不是鼓机键位，必须告警");
        assert_eq!(warning["code"], "drumNotesUnmapped");
        assert_eq!(warning["tracks"][0]["untriggeredNotes"], 1);
        assert_eq!(warning["tracks"][0]["unmappedPitches"][0], 60);

        let (mapped_only, mapped_id) = fixture(&[(36, 0), (38, 480)]);
        assert!(
            drum_untriggered_notes_warning(&mapped_only, &[mapped_id]).is_none(),
            "全部音符命中鼓机键位时不得误报"
        );
    }

    #[test]
    fn muted_track_does_not_warn_about_untriggered_notes() {
        let (mut project, track_id) = fixture(&[(60, 0)]);
        project.tracks.get_mut(&track_id).expect("track").mute = true;
        assert!(drum_untriggered_notes_warning(&project, &[track_id]).is_none());
    }
}

#[cfg(test)]
mod dc_phase_metric_tests {
    use super::{dc_phase_warnings, stereo_dc_metrics_interleaved};

    #[test]
    fn anti_phase_stereo_warns_and_reports_correlation_minus_one() {
        let mut samples = Vec::new();
        for i in 0..480 {
            let v = ((i as f32) * 0.05).sin();
            samples.push(v);
            samples.push(-v);
        }
        let metrics = stereo_dc_metrics_interleaved(&samples);
        assert!(
            metrics.correlation.is_some_and(|c| c < -0.9),
            "反相左右声道相关系数应接近 -1: {:?}",
            metrics.correlation
        );
        assert!(metrics.mono_sum_peak_db < -80.0, "反相折叠单声道应接近静音");
        let warnings = dc_phase_warnings(&metrics);
        assert!(
            warnings
                .iter()
                .any(|w| w["code"] == "stereoPhaseCancellation"),
            "反相立体声必须报 stereoPhaseCancellation: {warnings:?}"
        );
    }

    #[test]
    fn dc_offset_warns_and_reports_level() {
        let samples = [0.25_f32, 0.25, 0.3, 0.2, 0.27, 0.23];
        let metrics = stereo_dc_metrics_interleaved(&samples);
        assert!(metrics.dc_left > 0.2 && metrics.dc_right > 0.2);
        let warnings = dc_phase_warnings(&metrics);
        assert!(
            warnings.iter().any(|w| w["code"] == "dcOffsetDetected"),
            "明显直流必须报 dcOffsetDetected: {warnings:?}"
        );
        let clean = stereo_dc_metrics_interleaved(&[0.0_f32, 0.0, 0.5, 0.5, -0.5, -0.5]);
        assert!(dc_phase_warnings(&clean).is_empty(), "无 DC 同相应无声");
    }
}

#[cfg(test)]
mod plugin_warning_tests {
    use super::{plugins_not_executed_warning, solo_state_warning};
    use yeban_model::project::{ClipPlacement, TrackKind, TrackV3};
    use yeban_model::{EntityId, YebanProjectV1};

    #[test]
    fn unexecuted_plugins_emit_warning_and_empty_does_not() {
        assert!(plugins_not_executed_warning(&[]).is_none());
        let warning =
            plugins_not_executed_warning(&["FX: Ext [效果器] (未执行: 未绑定插件)".to_owned()])
                .expect("未执行插件必须告警");
        assert_eq!(warning["code"], "pluginsNotExecuted");
        assert_eq!(warning["count"], 1);
    }

    #[test]
    fn active_solo_state_is_reported_in_warning() {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let mut track = TrackV3 {
            id: track_id,
            name: "Solo".to_owned(),
            kind: TrackKind::Midi,
            solo: true,
            ..TrackV3::default()
        };
        let placement_id = EntityId::new();
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                solo: true,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        let warning = solo_state_warning(&project).expect("solo 状态必须告警");
        assert_eq!(warning["code"], "soloStateActive");
        assert_eq!(warning["soloTrackIds"][0], track_id.to_canonical_string());
        assert_eq!(
            warning["soloClipIds"][0],
            placement_id.to_canonical_string()
        );
    }
}

#[cfg(test)]
mod inter_render_sfz_cache_tests {
    use super::*;
    use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry};
    use yeban_model::{MidiNote, SamplerBinding, TrackKind, TrackV3};

    fn write_tone_wav(path: &Path, frames: usize, amp: f32) {
        let mut bytes = Vec::new();
        let data_len = (frames * 2) as u32;
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&96_000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames {
            let sample = amp * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin();
            bytes.extend_from_slice(&((sample * f32::from(i16::MAX)) as i16).to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn reuses_prepared_sfz_and_invalidates_on_sample_or_sfz_change() {
        let dir = std::env::temp_dir().join(format!("yeban-sfz-cache-{}", EntityId::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("tone.wav");
        let sfz = dir.join("inst.sfz");
        write_tone_wav(&wav, 200, 0.4);
        std::fs::write(&sfz, "<region> sample=tone.wav lokey=0 hikey=127\n").unwrap();
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let note_id = EntityId::new();
        let mut notes = BTreeMap::new();
        notes.insert(note_id, MidiNote::new(note_id, 0, 60, 480));
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "tone".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: "Sampler".to_owned(),
            kind: TrackKind::Midi,
            sampler: Some(SamplerBinding {
                path: sfz.display().to_string(),
                note_octave_override: None,
            }),
            ..TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 480,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        let assets: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
        let project_path = dir.join("p.yeban");
        let mut store = sfz::SampleStore::new();
        let limits = sfz::SampleLimits::default();
        let raw = sfz.display().to_string();
        let first = prepare_sampler_track(
            track_id,
            &raw,
            &project,
            &project_path,
            48_000.0,
            &mut store,
            limits,
            &assets,
        )
        .unwrap();
        assert!(!first.0.load.reused, "first prepare is a miss");
        let second = prepare_sampler_track(
            track_id,
            &raw,
            &project,
            &project_path,
            48_000.0,
            &mut store,
            limits,
            &assets,
        )
        .unwrap();
        assert!(
            second.0.load.reused,
            "second render must reuse cached SFZ PCM"
        );
        write_tone_wav(&wav, 240, 0.2);
        let after_sample = prepare_sampler_track(
            track_id,
            &raw,
            &project,
            &project_path,
            48_000.0,
            &mut store,
            limits,
            &assets,
        )
        .unwrap();
        assert!(
            !after_sample.0.load.reused,
            "sample file change must invalidate cache"
        );
        std::fs::write(
            &sfz,
            "<region> sample=tone.wav lokey=0 hikey=127\n// edited\n",
        )
        .unwrap();
        let after_sfz = prepare_sampler_track(
            track_id,
            &raw,
            &project,
            &project_path,
            48_000.0,
            &mut store,
            limits,
            &assets,
        )
        .unwrap();
        assert!(!after_sfz.0.load.reused, "SFZ change must invalidate cache");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod render_range_clamp_tests {
    use super::{
        AdmMetadata, AutomationDetail, RenderRequest, SampleFormat, SampleLimits,
        render_range_clamp_warning, resolve_render_range,
    };
    use yeban_model::{SampleRate, YebanProjectV1};

    fn request(start_tick: u64, end_tick: u64) -> RenderRequest {
        RenderRequest {
            format_index: 0,
            sample_rate: SampleRate::Hz48000,
            normalize: false,
            frames: None,
            duration_seconds_bits: None,
            target_lufs_bits: None,
            target_rms_db_bits: None,
            channels: 2,
            mastering_clipper_bits: None,
            mastering_limiter_bits: None,
            path: None,
            contributions: false,
            threads: None,
            threads_requested: None,
            sample_format: SampleFormat::Pcm24,
            sample_limits: SampleLimits::default(),
            start_tick: Some(start_tick),
            end_tick: Some(end_tick),
            section: None,
            adm: AdmMetadata::empty(),
            target_true_peak_db_bits: None,
            tolerance_lu_bits: None,
            max_passes: None,
            auto_headroom_peak_db_bits: None,
            disable_corrections: false,
            auto_limiter: false,
            tail_seconds_bits: None,
            pre_roll_seconds_bits: None,
            automation_detail: AutomationDetail::Summary,
        }
    }

    // 默认工程 120 BPM、48 kHz：1 tick = 25 帧。内容末端 182400 tick
    // （4560000 帧），三幕 section 边界 0 / 61440 / 122880 / 184320。
    const FULL_FRAMES: u64 = 4_560_000;

    fn resolve(start: u64, end: u64) -> Result<Option<super::RenderRange>, super::Fault> {
        resolve_render_range(
            &request(start, end),
            &YebanProjectV1::default().tempo(),
            48_000,
            FULL_FRAMES,
        )
    }

    #[test]
    fn last_section_end_beyond_content_clamps_with_warning() {
        let range = resolve(122_880, 184_320)
            .expect("末幕精确 section 边界应钳位成功而非拒绝")
            .expect("区间");
        assert_eq!(range.start_frame, 3_072_000);
        assert_eq!(range.requested_end_frame, 4_608_000);
        assert_eq!(range.end_frame, FULL_FRAMES);
        assert_eq!(range.clamped_frames(), 48_000);
        let warning = render_range_clamp_warning(range).expect("钳位必须明示 warning");
        assert_eq!(warning["code"], "renderRangeClampedToContentEnd");
        assert_eq!(warning["clampedFrames"], 48_000);
        assert_eq!(warning["requestedEndFrame"], 4_608_000);
        assert_eq!(warning["endFrame"], FULL_FRAMES);
        assert!(
            warning["hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("48000")),
            "warning 须含钳位量: {warning}"
        );
        let value = range.to_value();
        assert_eq!(value["requestedEndFrame"], 4_608_000);
        assert_eq!(value["clampedFrames"], 48_000);
    }

    #[test]
    fn earlier_sections_unchanged_without_warning() {
        for (start, end) in [(0, 61_440), (61_440, 122_880)] {
            let range = resolve(start, end).expect("内容内区间").expect("区间");
            assert_eq!(range.end_frame, range.requested_end_frame);
            assert_eq!(range.clamped_frames(), 0);
            assert!(render_range_clamp_warning(range).is_none());
            assert!(range.to_value().get("clampedFrames").is_none());
        }
    }

    #[test]
    fn fully_beyond_or_empty_range_still_rejected() {
        assert!(
            resolve(184_320, 245_760).is_err(),
            "完全越界区间仍须响亮拒绝"
        );
        assert!(resolve(122_880, 122_880).is_err(), "空区间仍须拒绝");
        assert!(
            resolve(182_400, 184_320).is_err(),
            "起点恰在内容末端钳位后为空，仍须拒绝"
        );
    }
}

#[cfg(test)]
mod pitch_bandlimit_render_tests {
    use super::{AdmMetadata, AutomationDetail, RenderRequest, SampleFormat, SampleLimits, build};
    use serde_json::Value;
    use std::collections::BTreeMap;
    use std::path::Path;
    use yeban_model::project::{
        ClipContent, ClipPlacement, ClipPoolEntry, RoutingEdge, RoutingKind,
    };
    use yeban_model::{
        AssetHash, EntityId, MidiNote, SampleRate, SamplerBinding, TrackKind, TrackV3,
        YebanProjectV1,
    };

    fn request(frames: u64) -> RenderRequest {
        RenderRequest {
            format_index: 0,
            sample_rate: SampleRate::Hz48000,
            normalize: false,
            frames: Some(frames),
            duration_seconds_bits: None,
            target_lufs_bits: None,
            target_rms_db_bits: None,
            channels: 2,
            mastering_clipper_bits: None,
            mastering_limiter_bits: None,
            path: None,
            contributions: false,
            threads: None,
            threads_requested: None,
            sample_format: SampleFormat::Pcm24,
            sample_limits: SampleLimits::default(),
            start_tick: None,
            end_tick: None,
            section: None,
            adm: AdmMetadata::empty(),
            target_true_peak_db_bits: None,
            tolerance_lu_bits: None,
            max_passes: None,
            auto_headroom_peak_db_bits: None,
            disable_corrections: false,
            auto_limiter: false,
            tail_seconds_bits: None,
            pre_roll_seconds_bits: None,
            automation_detail: AutomationDetail::Summary,
        }
    }

    fn sine_wav(freq_hz: f32, sample_rate: u32, frames: usize, amp: f32) -> Vec<u8> {
        let mut bytes = Vec::new();
        let data_len = (frames * 2) as u32;
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames {
            let sample =
                amp * (2.0 * std::f32::consts::PI * freq_hz * i as f32 / sample_rate as f32).sin();
            bytes.extend_from_slice(&((sample * f32::from(i16::MAX)) as i16).to_le_bytes());
        }
        bytes
    }

    fn add_track_route(project: &mut YebanProjectV1, track_id: EntityId) {
        for node in [track_id, project.master_bus_track_id] {
            if !project.routing_graph.nodes.contains(&node) {
                project.routing_graph.nodes.push(node);
            }
        }
        project.routing_graph.sort_nodes();
        let edge_id = EntityId::new();
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: track_id,
                destination_node: project.master_bus_track_id,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }

    fn clip_warning(freq_hz: f32, pitch_shift_cents: f32) -> Option<Value> {
        let bytes = sine_wav(freq_hz, 48_000, 48_000, 0.7);
        let asset = AssetHash::of_bytes(&bytes);
        let mut assets: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
        assets.insert(asset.clone(), bytes);
        let mut project = yeban_model::samples::default_project();
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "clip".to_owned(),
                content: ClipContent::Audio {
                    asset,
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: "Clip".to_owned(),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 480,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        add_track_route(&mut project, track_id);
        let artifact = build(
            &project,
            Path::new("/tmp/pitch-bandlimit-clip.yeban"),
            &request(12_000),
            0,
            &assets,
        )
        .expect("clip render succeeds");
        artifact
            .warnings
            .into_iter()
            .find(|warning| warning["code"] == "pitchExceedsNyquist")
    }

    #[test]
    fn clip_upward_pitch_bandlimit_emits_warning_and_normal_audio_does_not() {
        let warning = clip_warning(15_000.0, 1200.0).expect("15 kHz +1200 must warn");
        let examples = warning["examples"].as_array().expect("examples");
        assert!(examples.iter().any(|example| example["surface"] == "clip"));
        assert!(examples.iter().any(|example| example["pitchRatio"] == 2.0));
        assert!(
            warning["hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("带限"))
        );
        assert!(
            clip_warning(1_000.0, 1200.0).is_none(),
            "normal 1 kHz +1200 must not warn"
        );
    }

    fn sfz_warning(freq_hz: f32, notes: &[u8]) -> Option<Value> {
        let dir = std::env::temp_dir().join(format!("yeban-bandlimit-sfz-{}", EntityId::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("tone.wav");
        let sfz = dir.join("inst.sfz");
        std::fs::write(&wav, sine_wav(freq_hz, 48_000, 48_000, 0.5)).unwrap();
        std::fs::write(
            &sfz,
            "<region> sample=tone.wav pitch_keycenter=60 lokey=0 hikey=127\n",
        )
        .unwrap();
        let mut project = yeban_model::samples::default_project();
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut note_map = BTreeMap::new();
        for &pitch in notes {
            let note_id = EntityId::new();
            note_map.insert(note_id, MidiNote::new(note_id, 0, pitch, 480));
        }
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "notes".to_owned(),
                content: ClipContent::Midi { notes: note_map },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: "Sampler".to_owned(),
            kind: TrackKind::Midi,
            sampler: Some(SamplerBinding {
                path: sfz.display().to_string(),
                note_octave_override: None,
            }),
            ..TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 480,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        add_track_route(&mut project, track_id);
        let assets: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
        let artifact = build(&project, &dir.join("p.yeban"), &request(8_192), 0, &assets)
            .expect("sfz render succeeds");
        let _ = std::fs::remove_dir_all(&dir);
        artifact
            .warnings
            .into_iter()
            .find(|warning| warning["code"] == "pitchExceedsNyquist")
    }

    #[test]
    fn sfz_high_trigger_bandlimit_emits_warning_and_normal_sample_does_not() {
        let warning =
            sfz_warning(15_000.0, &[72, 84, 96]).expect("15 kHz high SFZ triggers must warn");
        let examples = warning["examples"].as_array().expect("examples");
        assert!(
            examples.len() >= 3,
            "x2/x4/x8 triggers should be listed: {examples:?}"
        );
        assert!(examples.iter().all(|example| example["surface"] == "sfz"));
        assert!(
            examples
                .iter()
                .any(|example| example["triggeredPitch"] == 96 && example["pitchRatio"] == 8.0)
        );
        assert!(
            examples
                .iter()
                .any(|example| example["triggeredPitch"] == 84 && example["pitchRatio"] == 4.0)
        );
        assert!(
            examples
                .iter()
                .any(|example| example["triggeredPitch"] == 72 && example["pitchRatio"] == 2.0)
        );
        assert!(
            sfz_warning(1_000.0, &[72]).is_none(),
            "normal low-frequency SFZ sample must not warn"
        );
    }

    #[test]
    fn unhandled_denoise_gate_emits_device_chain_dsp_skipped_warning() {
        let mut project = yeban_model::samples::default_project();
        let track_id = EntityId::new();
        let track = TrackV3 {
            id: track_id,
            name: "Vocal".to_owned(),
            kind: TrackKind::Audio,
            devices: vec![yeban_model::DeviceDefinition {
                id: EntityId::new(),
                name: "Denoise Gate".to_owned(),
                kind: yeban_model::DeviceKind::InternalEffect,
                bypassed: false,
                params: Vec::new(),
                latency_samples: 0,
                plugin: None,
                ir_asset: None,
            }],
            ..TrackV3::default()
        };
        project.tracks.insert(track_id, track);
        add_track_route(&mut project, track_id);
        let assets: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
        let artifact = build(
            &project,
            Path::new("/tmp/denoise-gate.yeban"),
            &request(2_048),
            0,
            &assets,
        )
        .expect("render succeeds");
        let warning = artifact
            .warnings
            .iter()
            .find(|w| w["code"] == "deviceChainDspSkipped")
            .expect("must emit deviceChainDspSkipped warning");
        assert!(warning["skippedTrackCount"].as_u64().unwrap_or(0) >= 1);
    }

    #[test]
    fn mono_loudness_measure_reports_finite_lufs_and_verdict() {
        use super::{
            LoudnessTarget, TARGET_TOLERANCE_LU, VERDICT_FAIL, VERDICT_PASS, VERDICT_UNMEASURABLE,
        };
        let sr = 48_000usize;
        let mono: Vec<f32> = (0..sr)
            .map(|i| 0.25 * libm::sinf(2.0 * core::f32::consts::PI * 1000.0 * i as f32 / sr as f32))
            .collect();
        let measured = LoudnessTarget::measure(sr as u32, 1, &mono, Some(-16.0));
        assert_ne!(measured.verdict, VERDICT_UNMEASURABLE);
        let lufs = measured.measured_lufs.expect("mono LUFS must be measured");
        assert!(lufs.is_finite());
        let expected_verdict = if (lufs - (-16.0)).abs() <= TARGET_TOLERANCE_LU {
            VERDICT_PASS
        } else {
            VERDICT_FAIL
        };
        assert_eq!(measured.verdict, expected_verdict);

        // Post-attenuation re-measurement must flip verdict when signal drops below tolerance.
        let attenuated: Vec<f32> = mono.iter().map(|s| s * 0.5).collect();
        let post = LoudnessTarget::measure(sr as u32, 1, &attenuated, Some(lufs));
        assert_eq!(post.verdict, VERDICT_FAIL);
        assert!(post.delta_lu.expect("delta") < -5.0);
    }

    #[test]
    fn offline_render_soloed_source_passes_through_unsoloed_aux_bus() {
        let mut project = yeban_model::samples::default_project();
        let src_id = EntityId::new();
        let bus_id = EntityId::new();
        let clip_id = EntityId::new();
        let mut notes = BTreeMap::new();
        let note = yeban_model::MidiNote::new(EntityId::new(), 0, 60, 1_920);
        notes.insert(note.id, note);
        project.clip_pool.insert(
            clip_id,
            yeban_model::ClipPoolEntry {
                id: clip_id,
                name: "Solo Lead".to_owned(),
                content: yeban_model::ClipContent::Midi { notes },
            },
        );
        let mut src = TrackV3 {
            id: src_id,
            name: "Lead".to_owned(),
            kind: TrackKind::Midi,
            solo: true,
            devices: vec![yeban_model::DeviceDefinition {
                id: EntityId::new(),
                name: "Synth".to_owned(),
                kind: yeban_model::DeviceKind::InternalInstrument,
                bypassed: false,
                params: Vec::new(),
                latency_samples: 0,
                plugin: None,
                ir_asset: None,
            }],
            ..TrackV3::default()
        };
        let placement = yeban_model::ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick: 0,
            duration_ticks: 1_920,
            ..yeban_model::ClipPlacement::default()
        };
        src.clips.insert(placement.id, placement);
        let bus = TrackV3 {
            id: bus_id,
            name: "Bus".to_owned(),
            kind: TrackKind::AuxReturn,
            ..TrackV3::default()
        };
        let master_id = project.master_bus_track_id;
        project.tracks.insert(src_id, src);
        project.tracks.insert(bus_id, bus);
        for node in [src_id, bus_id, master_id] {
            if !project.routing_graph.nodes.contains(&node) {
                project.routing_graph.nodes.push(node);
            }
        }
        project.routing_graph.sort_nodes();
        let edge1 = EntityId::new();
        project.routing_graph.edges.insert(
            edge1,
            RoutingEdge {
                id: edge1,
                source_node: src_id,
                destination_node: bus_id,
                kind: RoutingKind::TrackToBus,
                gain_db: Some(0.0),
                source_lane: None,
                dest_lane: None,
            },
        );
        let edge2 = EntityId::new();
        project.routing_graph.edges.insert(
            edge2,
            RoutingEdge {
                id: edge2,
                source_node: bus_id,
                destination_node: master_id,
                kind: RoutingKind::TrackToBus,
                gain_db: Some(0.0),
                source_lane: None,
                dest_lane: None,
            },
        );
        let assets: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
        let artifact = build(
            &project,
            Path::new("/tmp/solo-bus.yeban"),
            &request(2_048),
            0,
            &assets,
        )
        .expect("render succeeds");
        assert!(
            artifact.peak_after > 1e-4,
            "soloed source routed via un-soloed AuxReturn bus must be audible, got peak={}",
            artifact.peak_after
        );
    }
}
