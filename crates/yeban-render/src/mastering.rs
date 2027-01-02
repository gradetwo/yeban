//! 母带导出：**LRA（响度范围）测量**与**响度归一化导出预设**。

use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

use crate::dither::{BitDepth, DitherRng, quantize_shaped_to_le_bytes};
use crate::loudness::{ABSOLUTE_GATE_LUFS, GatedLoudness, LUFS_OFFSET_DB};
use crate::render::{RenderOutput, db_to_linear};
use crate::rf64::{
    Bext, ContainerKind, ContainerPlan, Loudness, PcmFormat, Rf64Error, write_container,
};
use yeban_dsp::clipper::Clipper;
/// 软削波段参数（C-1）：经本模块转出，消费方（如 `yeban-mcp` 的
pub use yeban_dsp::clipper::ClipperParams;
use yeban_dsp::limiter::Limiter;
/// 砖墙真峰值限幅段参数：经本模块转出，供 `ExportPreset::with_limiter` 与 MCP `masteringLimiter` 共用。
pub use yeban_dsp::limiter::LimiterParams;
use yeban_dsp::meter::TruePeakDetector;

/// LRA 的**相对门限**（LU）: 相对"过了绝对门限的短时值的平均响度"再降 20 LU。
pub const LRA_RELATIVE_GATE_LU: f64 = -20.0;

/// 流媒体常见的目标节目响度（LUFS）。**工程选择**: 规范未定义响度目标（模块文档 §"规范状态"）。
pub const STREAMING_TARGET_LUFS: f32 = -14.0;

/// EBU R128 的目标节目响度（LUFS）。**工程选择**: 规范未定义响度目标（模块文档 §"规范状态"）。
pub const EBU_R128_TARGET_LUFS: f32 = -23.0;

/// 两个内置预设共用的真峰值上限（dBTP）。**工程选择**: 规范未定义真峰值上限。
pub const DEFAULT_TRUE_PEAK_CEILING_DBTP: f32 = -1.0;

/// 导出侧"达到目标响度"的判定容差（LU）。
pub const LOUDNESS_TARGET_TOLERANCE_LU: f32 = 0.5;

/// 真峰值检测器的**过采样倍数**（`yeban_dsp::meter::TruePeakDetector` 的相位数）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TruePeakOversampling {
    /// 8× —— `yeban_dsp::meter::TruePeakDetector::new()` 的默认口径（逐通道计量）。
    Eight,
    /// 16× —— 母带母线 / 导出天花板口径。
    Sixteen,
}

impl TruePeakOversampling {
    /// 相位数（`L`）。就是传给 `TruePeakDetector::with_oversampling` 的那个数。
    #[must_use]
    pub const fn phases(self) -> usize {
        match self {
            Self::Eight => 8,
            Self::Sixteen => 16,
        }
    }
}

/// 本模块（母带母线 / 导出天花板）使用的真峰值过采样倍数。
pub const MASTERING_TRUE_PEAK_OVERSAMPLING: TruePeakOversampling = TruePeakOversampling::Sixteen;

/// 一次母带测量的全部读数（离线、一次性）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasterLoudness {
    /// 门限积分响度（LUFS）。测不出 ⇒ `NEG_INFINITY`。
    pub integrated_lufs: f32,
    /// 响度范围 LRA（LU）。样本不足 3 s、或没有任何短时值过门限 ⇒ `None`。
    pub loudness_range_lu: Option<f32>,
    /// 迄今最大的瞬时（400 ms）读数（LUFS）。从未填满窗口 ⇒ `NEG_INFINITY`。
    pub max_momentary_lufs: f32,
    /// 迄今最大的短时（3 s）读数（LUFS）。从未填满窗口 ⇒ `NEG_INFINITY`。
    pub max_short_term_lufs: f32,
    /// 真峰值（dBTP）。幅度为 0 ⇒ `NEG_INFINITY`。
    pub true_peak_dbtp: f32,
    /// [`Self::true_peak_dbtp`] 的口径（过采样倍数）。
    pub oversampling: TruePeakOversampling,
}

impl MasterLoudness {
    /// 门限积分响度是否**测得出**（有限数）。
    #[must_use]
    pub fn integrated_is_measurable(&self) -> bool {
        self.integrated_lufs.is_finite()
    }

    /// 转成 `bext` v2 的 EBU R128 响度块（[ARCH-FMT-001], `crates/yeban-render/src/rf64.rs:258`）。
    #[must_use]
    pub fn to_bext_loudness(&self) -> Loudness {
        fn lufs(value: f32) -> i16 {
            if value.is_finite() {
                Loudness::from_lufs(value)
            } else {
                Loudness::UNKNOWN
            }
        }
        Loudness {
            loudness_value: lufs(self.integrated_lufs),
            loudness_range: match self.loudness_range_lu {
                Some(range) if range.is_finite() => Loudness::from_lufs(range),
                _ => Loudness::UNKNOWN,
            },
            max_true_peak_level: if self.true_peak_dbtp.is_finite() {
                Loudness::from_dbtp(self.true_peak_dbtp)
            } else {
                Loudness::UNKNOWN
            },
            max_momentary_loudness: lufs(self.max_momentary_lufs),
            max_short_term_loudness: lufs(self.max_short_term_lufs),
        }
    }
}

/// 增益是**被哪个约束定下来的**。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GainBound {
    /// 增益由**目标响度**定下, 且没有突破真峰值上限。
    LoudnessTarget,
    /// 增益由**真峰值上限**定下 ⇒ 目标响度**没有**达到（上限赢了）。
    TruePeakCeiling,
    /// 没有任何约束需要改变样本（增益 0 dB）: 没给目标、上限本就满足, 或响度测不出。
    NothingToDo,
}

/// 一次归一化的结果: 实际增益 + 谁定下了它 + 前后两次测量。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NormalizeOutcome {
    /// 实际施加的增益（dB）。`0.0` 表示样本**逐位未改动**。
    pub gain_db: f32,
    /// 定下这个增益的约束。
    pub bound: GainBound,
    /// 施加**之前**的测量（clipper 之前）。
    pub before: MasterLoudness,
    /// 施加**之后**的测量（重新测一遍, 不是推算的）。
    pub after: MasterLoudness,
    /// clipper 削掉的 crest（dB）= 施加前 crest − clipper 后 crest；
    pub crest_reduction_db: f32,
    /// **响亮回执**：复测后仍达不到目标时的差距（dB，正数）；
    pub target_shortfall_db: Option<f32>,
    /// 与 [`Self::target_shortfall_db`] 同生：差距存在且 clipper 已挂
    pub limits_reached: bool,
}

/// 导出预设: 目标响度 + 真峰值上限。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExportPreset {
    /// 目标门限积分响度（LUFS）。
    target_lufs: Option<f32>,
    /// 真峰值上限（dBTP）。
    true_peak_ceiling_dbtp: Option<f32>,
    /// 可选的软削波段（C-1）：在增益伺服**之前**先降 crest，
    clipper: Option<ClipperParams>,
    /// 可选的砖墙真峰值限幅段：与 `target_lufs` 同给时走「响度伺服 + 限幅器」一体化闭环。
    limiter: Option<LimiterParams>,
}

impl ExportPreset {
    /// 由目标与上限构造（无 clipper/limiter 段，与旧行为逐位一致）。
    #[must_use]
    pub const fn new(target_lufs: Option<f32>, true_peak_ceiling_dbtp: Option<f32>) -> Self {
        Self {
            target_lufs,
            true_peak_ceiling_dbtp,
            clipper: None,
            limiter: None,
        }
    }

    /// 挂上软削波段（C-1）。参数在施加时 `sanitised()`。
    #[must_use]
    pub const fn with_clipper(mut self, clipper: Option<ClipperParams>) -> Self {
        self.clipper = clipper;
        self
    }

    /// 已挂的软削波段参数。
    #[must_use]
    pub const fn clipper(&self) -> Option<ClipperParams> {
        self.clipper
    }

    /// 挂上砖墙真峰值限幅段（与 `target_lufs` 同给时自动闭环对齐响度与真峰值天花板）。
    #[must_use]
    pub const fn with_limiter(mut self, limiter: Option<LimiterParams>) -> Self {
        self.limiter = limiter;
        self
    }

    /// 已挂的砖墙真峰值限幅段参数。
    #[must_use]
    pub const fn limiter(&self) -> Option<LimiterParams> {
        self.limiter
    }

    /// 流媒体预设: [`STREAMING_TARGET_LUFS`] + [`DEFAULT_TRUE_PEAK_CEILING_DBTP`]。
    #[must_use]
    pub const fn streaming() -> Self {
        Self::new(
            Some(STREAMING_TARGET_LUFS),
            Some(DEFAULT_TRUE_PEAK_CEILING_DBTP),
        )
    }

    /// EBU R128 预设: [`EBU_R128_TARGET_LUFS`] + [`DEFAULT_TRUE_PEAK_CEILING_DBTP`]。
    #[must_use]
    pub const fn ebu_r128() -> Self {
        Self::new(
            Some(EBU_R128_TARGET_LUFS),
            Some(DEFAULT_TRUE_PEAK_CEILING_DBTP),
        )
    }

    /// 目标响度（LUFS）。
    #[must_use]
    pub const fn target_lufs(&self) -> Option<f32> {
        self.target_lufs
    }

    /// 真峰值上限（dBTP）。
    #[must_use]
    pub const fn true_peak_ceiling_dbtp(&self) -> Option<f32> {
        self.true_peak_ceiling_dbtp
    }

    /// 按预设**就地**给母带施加增益, 并返回前后两次测量。
    #[must_use]
    pub fn apply(
        &self,
        sample_rate: u32,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Option<NormalizeOutcome> {
        self.apply_at(sample_rate, left, right, MASTERING_TRUE_PEAK_OVERSAMPLING)
    }

    /// 与 [`Self::apply`] 相同, 但**显式指定**真峰值过采样倍数。
    #[must_use]
    pub fn apply_at(
        &self,
        sample_rate: u32,
        left: &mut [f32],
        right: &mut [f32],
        oversampling: TruePeakOversampling,
    ) -> Option<NormalizeOutcome> {
        let before = measure_master_at(sample_rate, left, right, oversampling)?;
        let mut crest_reduction_db = 0.0f32;
        let stage = if let Some(clipper_params) = self.clipper {
            let mut clipper = Clipper::new();
            clipper.configure(sample_rate as f32);
            clipper.set_params(clipper_params);
            if clipper.is_active() {
                clipper.process(left, right);
                let interim = measure_master_at(sample_rate, left, right, oversampling)?;
                if before.integrated_is_measurable()
                    && interim.integrated_is_measurable()
                    && before.true_peak_dbtp.is_finite()
                    && interim.true_peak_dbtp.is_finite()
                {
                    let crest_before = before.true_peak_dbtp - before.integrated_lufs;
                    let crest_after = interim.true_peak_dbtp - interim.integrated_lufs;
                    crest_reduction_db = (crest_before - crest_after).max(0.0);
                }
                interim
            } else {
                before
            }
        } else {
            before
        };
        let (gain_db, bound, after) = if let Some(mut limiter_params) = self.limiter {
            limiter_params = limiter_params.sanitised();
            if let Some(tp_ceil) = self.true_peak_ceiling_dbtp
                && tp_ceil.is_finite()
            {
                limiter_params.ceiling_db = limiter_params.ceiling_db.min(tp_ceil);
            }
            if limiter_params.threshold_db > limiter_params.ceiling_db {
                limiter_params.threshold_db = limiter_params.ceiling_db;
            }
            let frames = left.len().min(right.len());
            if let Some(target) = self.target_lufs
                && target.is_finite()
                && stage.integrated_is_measurable()
            {
                let base_l = left[..frames].to_vec();
                let base_r = right[..frames].to_vec();
                let mut drive_db = (target - stage.integrated_lufs).clamp(-48.0, 36.0);
                let mut best_err = f32::INFINITY;
                let mut best_drive = drive_db;
                let mut best_l = Vec::new();
                let mut best_r = Vec::new();
                let mut best_m = stage;
                for _pass in 0..5 {
                    let linear = db_to_linear(drive_db);
                    let mut work_l: Vec<f32> = base_l.iter().map(|&s| s * linear).collect();
                    let mut work_r: Vec<f32> = base_r.iter().map(|&s| s * linear).collect();
                    apply_brickwall_limiter(sample_rate, &mut work_l, &mut work_r, limiter_params);
                    let mut measured =
                        measure_master_at(sample_rate, &work_l, &work_r, oversampling)?;
                    if let Some(tp_ceil) = self.true_peak_ceiling_dbtp
                        && tp_ceil.is_finite()
                        && measured.true_peak_dbtp.is_finite()
                        && measured.true_peak_dbtp > tp_ceil
                    {
                        let trim_lin = db_to_linear(tp_ceil - measured.true_peak_dbtp);
                        for s in work_l.iter_mut().chain(work_r.iter_mut()) {
                            *s *= trim_lin;
                        }
                        measured = measure_master_at(sample_rate, &work_l, &work_r, oversampling)?;
                    }
                    let err = if measured.integrated_is_measurable() {
                        target - measured.integrated_lufs
                    } else {
                        f32::INFINITY
                    };
                    if err.abs() < best_err {
                        best_err = err.abs();
                        best_drive = drive_db;
                        best_l = work_l;
                        best_r = work_r;
                        best_m = measured;
                    }
                    if err.abs() <= LOUDNESS_TARGET_TOLERANCE_LU * 0.4 {
                        break;
                    }
                    if !err.is_finite() {
                        break;
                    }
                    let next_drive = (drive_db + err).clamp(-48.0, 36.0);
                    if (next_drive - drive_db).abs() < 0.05 {
                        break;
                    }
                    drive_db = next_drive;
                }
                if !best_l.is_empty() {
                    left[..frames].copy_from_slice(&best_l);
                    right[..frames].copy_from_slice(&best_r);
                }
                if before.integrated_is_measurable()
                    && best_m.integrated_is_measurable()
                    && before.true_peak_dbtp.is_finite()
                    && best_m.true_peak_dbtp.is_finite()
                {
                    let crest_before = before.true_peak_dbtp - before.integrated_lufs;
                    let crest_after = best_m.true_peak_dbtp - best_m.integrated_lufs;
                    crest_reduction_db = (crest_before - crest_after).max(0.0);
                }
                let hit_ceiling = target - best_m.integrated_lufs > LOUDNESS_TARGET_TOLERANCE_LU;
                (
                    best_drive,
                    if hit_ceiling {
                        GainBound::TruePeakCeiling
                    } else {
                        GainBound::LoudnessTarget
                    },
                    best_m,
                )
            } else {
                apply_brickwall_limiter(sample_rate, left, right, limiter_params);
                let mut measured = measure_master_at(sample_rate, left, right, oversampling)?;
                if let Some(tp_ceil) = self.true_peak_ceiling_dbtp
                    && tp_ceil.is_finite()
                    && measured.true_peak_dbtp.is_finite()
                    && measured.true_peak_dbtp > tp_ceil
                {
                    let trim_lin = db_to_linear(tp_ceil - measured.true_peak_dbtp);
                    for s in left[..frames].iter_mut().chain(right[..frames].iter_mut()) {
                        *s *= trim_lin;
                    }
                    measured = measure_master_at(sample_rate, left, right, oversampling)?;
                }
                if before.integrated_is_measurable()
                    && measured.integrated_is_measurable()
                    && before.true_peak_dbtp.is_finite()
                    && measured.true_peak_dbtp.is_finite()
                {
                    let crest_before = before.true_peak_dbtp - before.integrated_lufs;
                    let crest_after = measured.true_peak_dbtp - measured.integrated_lufs;
                    crest_reduction_db = (crest_before - crest_after).max(0.0);
                }
                (0.0, GainBound::TruePeakCeiling, measured)
            }
        } else {
            let mut gain_db = 0.0f32;
            let mut bound = GainBound::NothingToDo;
            let mut operands: Option<(f32, f32)> = None;

            if let Some(target) = self.target_lufs
                && target.is_finite()
                && stage.integrated_is_measurable()
            {
                gain_db = target - stage.integrated_lufs;
                bound = GainBound::LoudnessTarget;
                operands = Some((target, stage.integrated_lufs));
            }

            if let Some(ceiling) = self.true_peak_ceiling_dbtp
                && ceiling.is_finite()
                && stage.true_peak_dbtp.is_finite()
            {
                let allowed_db = ceiling - stage.true_peak_dbtp;
                if allowed_db < gain_db {
                    gain_db = allowed_db;
                    bound = GainBound::TruePeakCeiling;
                    operands = Some((ceiling, stage.true_peak_dbtp));
                }
            }

            if let Some((demand, actual)) = operands
                && within_measurement_resolution(demand, actual, gain_db)
            {
                gain_db = 0.0;
            }

            let after = if gain_db != 0.0 {
                let linear = db_to_linear(gain_db);
                let frames = left.len().min(right.len());
                for sample in left[..frames].iter_mut().chain(right[..frames].iter_mut()) {
                    *sample *= linear;
                }
                measure_master_at(sample_rate, left, right, oversampling)?
            } else {
                stage
            };
            (gain_db, bound, after)
        };
        let target_shortfall_db = match self.target_lufs {
            Some(target)
                if target.is_finite()
                    && after.integrated_is_measurable()
                    && target - after.integrated_lufs > LOUDNESS_TARGET_TOLERANCE_LU =>
            {
                Some(target - after.integrated_lufs)
            }
            _ => None,
        };
        let limits_reached = target_shortfall_db.is_some()
            && (self.clipper.is_some()
                || self.limiter.is_some()
                || bound == GainBound::TruePeakCeiling);
        Some(NormalizeOutcome {
            gain_db,
            bound,
            before,
            after,
            crest_reduction_db,
            target_shortfall_db,
            limits_reached,
        })
    }
}

/// 离线零相位偏移的砖墙真峰值限幅器：补齐 `lookahead` 尾零并剥除前导延迟，保证输出长度与时间线逐样本对齐。
pub fn apply_brickwall_limiter(
    sample_rate: u32,
    left: &mut [f32],
    right: &mut [f32],
    params: LimiterParams,
) {
    let frames = left.len().min(right.len());
    if frames == 0 {
        return;
    }
    let config = params.sanitised().config(sample_rate as f32);
    let latency = config.lookahead;
    let mut limiter = Limiter::<{ yeban_dsp::limiter::LIMITER_MAX_LOOKAHEAD }>::with_config(config);
    let mut ext_l = Vec::with_capacity(frames + latency);
    let mut ext_r = Vec::with_capacity(frames + latency);
    ext_l.extend_from_slice(&left[..frames]);
    ext_r.extend_from_slice(&right[..frames]);
    ext_l.resize(frames + latency, 0.0);
    ext_r.resize(frames + latency, 0.0);
    limiter.process_stereo(&mut ext_l, &mut ext_r);
    left[..frames].copy_from_slice(&ext_l[latency..latency + frames]);
    right[..frames].copy_from_slice(&ext_r[latency..latency + frames]);
}

/// 残差是否**小到不能与测量本身的舍入区分**: `≤ 1 ULP`（按两个操作数里量级较大的那个取）。
fn within_measurement_resolution(demand: f32, actual: f32, residual: f32) -> bool {
    let magnitude = demand.abs().max(actual.abs());
    let resolution = magnitude.next_up() - magnitude;
    resolution.is_finite() && residual.abs() <= resolution
}

/// 母带导出被拒绝的原因。
#[derive(Clone, Debug, PartialEq)]
pub enum MasterExportError {
    /// 采样率不在内置五档（44.1 / 48 / 88.2 / 96 / 192 kHz）里 ⇒ 响度读数会错 ⇒ 拒绝。
    UnsupportedSampleRate(u32),
    /// 声道数不是 2（响度计量与常设预设都是立体声口径）⇒ 拒绝, **不**做下混。
    NotStereo(usize),
    /// 交错缓冲的长度不是偶数 ⇒ 最后一个样本落单 ⇒ 拒绝, **不**静默丢弃它。
    RaggedInterleavedBuffer(usize),
    /// `bext` 模板的版本不是 1 或 2 ⇒ 既不写, 也不猜。
    UnsupportedBextVersion(u16),
    /// `bext` 模板的某个文本字段取值在字段编码里**无法表示**（含 NUL）⇒ 既不写, 也不截断。
    UnrepresentableBextField {
        /// 出问题的字段名（BWF 的字段名, 如 `Description`）。
        field: &'static str,
    },
    /// `bext` 模板的版本小于 2 ⇒ 它没有 EBU R128 响度字段 [ARCH-FMT-001]。
    BextCannotCarryLoudness(u16),
    /// 母带缓冲里有 `NaN` / `±inf` 样本 ⇒ 拒绝, **不**静默换成一个 0 样本。
    NonFiniteSamples {
        /// 交错缓冲里第一个非有限样本的下标（样本计数, 不是帧计数）。
        index: usize,
        /// 那个非有限样本本身（`NaN` / `+inf` / `-inf`）。
        value: f32,
    },
    /// 容器写入失败（透传 [`Rf64Error`]）。
    Container(Rf64Error),
}

impl core::fmt::Display for MasterExportError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnsupportedSampleRate(rate) => {
                write!(
                    f,
                    "响度计量不支持 {rate} Hz（内置档位: 44.1/48/88.2/96/192 kHz）"
                )
            }
            Self::NotStereo(channels) => {
                write!(f, "母带导出只支持立体声, 实际 {channels} 声道")
            }
            Self::RaggedInterleavedBuffer(len) => {
                write!(f, "交错缓冲长度 {len} 不是偶数（立体声的帧必须成对）")
            }
            Self::UnsupportedBextVersion(version) => write!(
                f,
                "bext 版本 {version} 的字段表未核验（读取器只接受 1 与 2）; \
                 写出去就会产出一个本 crate 读不回来的容器"
            ),
            Self::UnrepresentableBextField { field } => write!(
                f,
                "bext 的 {field} 字段取值含 NUL: 读取器在 NUL 处停止（或裁掉尾随 NUL）, \
                 写出去的元数据与请求的不是同一个值"
            ),
            Self::BextCannotCarryLoudness(version) => write!(
                f,
                "bext 版本 {version} 没有 EBU R128 响度字段, 无法承载实测响度 [ARCH-FMT-001]"
            ),
            Self::NonFiniteSamples { index, value } => write!(
                f,
                "母带缓冲的第 {index} 个样本是 {value}（非有限）; 导出会静默丢弃它, 因此拒绝"
            ),
            Self::Container(error) => write!(f, "容器写入失败: {error}"),
        }
    }
}

impl std::error::Error for MasterExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Container(error) => Some(error),
            _ => None,
        }
    }
}

/// 一次母带导出的产物。
#[derive(Clone, Debug, PartialEq)]
pub struct MasterExport {
    /// 整个容器文件的字节（头部 + `data` 负载 + 补位字节）。
    pub file: Vec<u8>,
    /// `data` chunk 的负载（抖动/量化之后的 PCM 字节）。
    pub payload: Vec<u8>,
    /// 写进容器的 `bext` 块。它的 `loudness` 是**实测**值, 不是模板里的哨兵。
    pub bext: Bext,
    /// 预设的结果（实际增益、谁定下它、增益前后两次测量）。
    pub outcome: NormalizeOutcome,
    /// 导出的位深。
    pub depth: BitDepth,
    /// 导出的帧数（= 交错缓冲长度 / 2）。
    pub frames: u64,
    /// **文件字节**的 SHA-256（判"同种子 ⇒ 逐字节相同"的载体; 不是样本的摘要）。
    pub digest: [u8; 32],
}

/// 扫出交错缓冲里**第一个** `NaN` / `±inf` 样本; 全部有限 ⇒ `Ok(())`。
fn require_finite_samples(samples: &[f32]) -> Result<(), MasterExportError> {
    match samples
        .iter()
        .copied()
        .enumerate()
        .find(|(_, value)| !value.is_finite())
    {
        Some((index, value)) => Err(MasterExportError::NonFiniteSamples { index, value }),
        None => Ok(()),
    }
}

/// 把一次渲染产物落成带**实测**响度元数据的广播级容器文件 [ARCH-FMT-001]。
pub fn export_master(
    sample_rate: u32,
    master: &mut RenderOutput,
    preset: ExportPreset,
    depth: BitDepth,
    preferred: ContainerKind,
    metadata: &Bext,
    rng: &mut impl DitherRng,
) -> Result<MasterExport, MasterExportError> {
    if master.channels != 2 {
        return Err(MasterExportError::NotStereo(master.channels));
    }
    if !master.samples.len().is_multiple_of(2) {
        return Err(MasterExportError::RaggedInterleavedBuffer(
            master.samples.len(),
        ));
    }
    if !matches!(metadata.version, 1 | 2) {
        return Err(MasterExportError::UnsupportedBextVersion(metadata.version));
    }
    if metadata.version < 2 {
        return Err(MasterExportError::BextCannotCarryLoudness(metadata.version));
    }
    if let Some(field) = metadata.field_that_does_not_round_trip() {
        return Err(MasterExportError::UnrepresentableBextField { field });
    }
    require_finite_samples(&master.samples)?;

    let frames = master.samples.len() / 2;

    let mut left: Vec<f32> = Vec::with_capacity(frames);
    let mut right: Vec<f32> = Vec::with_capacity(frames);
    for pair in master.samples.as_chunks::<2>().0 {
        left.push(pair[0]);
        right.push(pair[1]);
    }

    let outcome = preset
        .apply(sample_rate, &mut left, &mut right)
        .ok_or(MasterExportError::UnsupportedSampleRate(sample_rate))?;

    if outcome.gain_db != 0.0 || preset.clipper().is_some() {
        require_finite_samples(&left)?;
        require_finite_samples(&right)?;

        for (slot, (left_sample, right_sample)) in master
            .samples
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(left.iter().zip(right.iter()))
        {
            slot[0] = *left_sample;
            slot[1] = *right_sample;
        }
    }
    let mut bext = metadata.clone();
    bext.loudness = Some(outcome.after.to_bext_loudness());

    master.digest = RenderOutput::digest_of(&master.samples);
    let payload = quantize_shaped_to_le_bytes(&master.samples, 2, depth, rng);

    let format = if depth.is_integer() {
        PcmFormat::integer(2, sample_rate, depth.bits())
    } else {
        PcmFormat::float(2, sample_rate, depth.bits())
    };
    let plan = ContainerPlan::for_payload(
        preferred,
        format,
        payload.len() as u64,
        frames as u64,
        Some(bext.clone()),
    );
    let mut file: Vec<u8> = Vec::with_capacity(plan.header_bytes().len() + payload.len() + 1);
    write_container(&mut file, &plan, &payload).map_err(MasterExportError::Container)?;

    Ok(MasterExport {
        digest: sha256_of(&file),
        file,
        payload,
        bext,
        outcome,
        depth,
        frames: frames as u64,
    })
}

/// 对任意字节串取 SHA-256。
fn sha256_of(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let output = hasher.finalize();
    let mut digest = [0u8; 32];
    for (slot, byte) in digest.iter_mut().zip(output.iter()) {
        *slot = *byte;
    }
    digest
}

/// 测一段母带的全部读数; 采样率不受支持 ⇒ `None`。
#[must_use]
pub fn measure_master(sample_rate: u32, left: &[f32], right: &[f32]) -> Option<MasterLoudness> {
    measure_master_at(sample_rate, left, right, MASTERING_TRUE_PEAK_OVERSAMPLING)
}

/// 与 [`measure_master`] 相同，但渲染中途取消时中途返回 `None`
/// （T-FIX-2016184：16× 真峰值检测是离线导出里最贵的逐样本环节；
/// 调用方凭令牌区分“取消”与“测不出”）。
#[must_use]
pub fn measure_master_cancellable(
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
    cancel: Option<&AtomicBool>,
) -> Option<MasterLoudness> {
    measure_master_cancellable_at(
        sample_rate,
        left,
        right,
        MASTERING_TRUE_PEAK_OVERSAMPLING,
        cancel,
    )
}

/// 扫描切片中已经通过多相 FIR 中心抽头（phase 0）的全局最大幅度，作为真峰值的精确下界。
fn global_phase0_sample_peak(samples: &[f32]) -> f32 {
    let valid_len = samples
        .len()
        .saturating_sub(yeban_dsp::meter::TRUE_PEAK_LATENCY_SAMPLES);
    if valid_len == 0 {
        return 0.0;
    }
    let slice = &samples[..valid_len];
    if slice.len() >= TRUE_PEAK_PAR_CHUNK_FRAMES * 2 {
        slice
            .par_chunks(TRUE_PEAK_PAR_CHUNK_FRAMES)
            .map(yeban_dsp::meter::scan_max_magnitude)
            .reduce(|| 0.0f32, f32::max)
    } else {
        yeban_dsp::meter::scan_max_magnitude(slice)
    }
}

/// 扫描交错立体声切片中已通过多相 FIR 中心抽头的全局最大幅度（精确下界）。
fn global_interleaved_phase0_sample_peak(samples: &[f32]) -> f32 {
    let frames = samples.len() / 2;
    let valid_frames = frames.saturating_sub(yeban_dsp::meter::TRUE_PEAK_LATENCY_SAMPLES);
    if valid_frames == 0 {
        return 0.0;
    }
    let slice = &samples[..valid_frames * 2];
    if valid_frames >= TRUE_PEAK_PAR_CHUNK_FRAMES * 2 {
        slice
            .par_chunks(TRUE_PEAK_PAR_CHUNK_FRAMES * 2)
            .map(yeban_dsp::meter::scan_max_magnitude)
            .reduce(|| 0.0f32, f32::max)
    } else {
        yeban_dsp::meter::scan_max_magnitude(slice)
    }
}

/// 在立体声交错缓冲上分块并行计算母带口径（16×）真峰值（dBTP），
/// 用全局 phase-0 样本峰值预置跨线程共享递增下界（L1 范数安全跳过低/中电平整块，
/// 100% 逐位一致），仅占 32 KiB 栈缓冲（零整曲反交错分配）。
#[must_use]
pub fn measure_interleaved_true_peak_cancellable(
    sample_rate: u32,
    samples: &[f32],
    cancel: Option<&AtomicBool>,
) -> Option<f32> {
    GatedLoudness::for_sample_rate(sample_rate as f32)?;
    let peak = measure_interleaved_true_peak_linear(
        samples,
        MASTERING_TRUE_PEAK_OVERSAMPLING.phases(),
        cancel,
    )?;
    Some(amplitude_to_dbtp(peak))
}

fn measure_interleaved_true_peak_linear(
    samples: &[f32],
    phases: usize,
    cancel: Option<&AtomicBool>,
) -> Option<f32> {
    if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
        return None;
    }
    let frames = samples.len() / 2;
    if frames == 0 {
        return Some(0.0);
    }
    let l1_bound = yeban_dsp::meter::true_peak_l1_bound(phases);
    let seed_floor = global_interleaved_phase0_sample_peak(samples);
    let shared_floor = std::sync::atomic::AtomicU32::new(seed_floor.to_bits());
    let num_chunks = frames.div_ceil(TRUE_PEAK_PAR_CHUNK_FRAMES);

    let process_chunk = |chunk_idx: usize| -> Option<f32> {
        if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
            return None;
        }
        let start = chunk_idx * TRUE_PEAK_PAR_CHUNK_FRAMES;
        let end = (start + TRUE_PEAK_PAR_CHUNK_FRAMES).min(frames);
        let prefix_start = start.saturating_sub(TRUE_PEAK_PREFIX_SAMPLES);
        let cur_floor = f32::from_bits(shared_floor.load(Ordering::Relaxed));
        let chunk_max = yeban_dsp::meter::scan_max_magnitude(&samples[prefix_start * 2..end * 2]);
        if chunk_max * l1_bound <= cur_floor {
            return Some(cur_floor);
        }
        let mut det_l = TruePeakDetector::with_oversampling(phases)
            .expect("TruePeakOversampling 的两档都必须被 yeban-dsp 支持");
        let mut det_r = TruePeakDetector::with_oversampling(phases)
            .expect("TruePeakOversampling 的两档都必须被 yeban-dsp 支持");
        const SUB_FRAMES: usize = 4096;
        let mut left_buf = [0.0_f32; SUB_FRAMES];
        let mut right_buf = [0.0_f32; SUB_FRAMES];
        if start > prefix_start {
            let prefix_len = start - prefix_start;
            for ((dst_l, dst_r), &[l, r]) in left_buf[..prefix_len]
                .iter_mut()
                .zip(right_buf[..prefix_len].iter_mut())
                .zip(
                    samples[prefix_start * 2..start * 2]
                        .as_chunks::<2>()
                        .0
                        .iter(),
                )
            {
                *dst_l = l;
                *dst_r = r;
            }
            det_l.seed_window(&left_buf[..prefix_len]);
            det_r.seed_window(&right_buf[..prefix_len]);
        }
        let mut peak = cur_floor;
        let mut offset = start;
        while offset < end {
            if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
                return None;
            }
            let n = (end - offset).min(SUB_FRAMES);
            let sub_slice = &samples[offset * 2..(offset + n) * 2];
            let sub_floor = peak.max(f32::from_bits(shared_floor.load(Ordering::Relaxed)));
            let prefix_lo = offset.saturating_sub(TRUE_PEAK_PREFIX_SAMPLES);
            let sub_max =
                yeban_dsp::meter::scan_max_magnitude(&samples[prefix_lo * 2..(offset + n) * 2]);
            if sub_max * l1_bound <= sub_floor {
                let tail_start = (offset + n).saturating_sub(TRUE_PEAK_PREFIX_SAMPLES + 1);
                let tail_n = (offset + n) - tail_start;
                for ((dst_l, dst_r), &[l, r]) in left_buf[..tail_n]
                    .iter_mut()
                    .zip(right_buf[..tail_n].iter_mut())
                    .zip(
                        samples[tail_start * 2..(offset + n) * 2]
                            .as_chunks::<2>()
                            .0
                            .iter(),
                    )
                {
                    *dst_l = l;
                    *dst_r = r;
                }
                det_l.seed_window(&left_buf[..tail_n]);
                det_r.seed_window(&right_buf[..tail_n]);
                offset += n;
                continue;
            }
            for ((dst_l, dst_r), &[l, r]) in left_buf[..n]
                .iter_mut()
                .zip(right_buf[..n].iter_mut())
                .zip(sub_slice.as_chunks::<2>().0.iter())
            {
                *dst_l = l;
                *dst_r = r;
            }
            let pl = det_l.process_with_floor(&left_buf[..n], sub_floor);
            let pr = det_r.process_with_floor(&right_buf[..n], sub_floor.max(pl));
            let local = pl.max(pr);
            if local > peak {
                peak = local;
            }
            if local.is_finite() && local > sub_floor && local > 0.0 {
                shared_floor.fetch_max(local.to_bits(), Ordering::Relaxed);
            }
            offset += n;
        }
        Some(peak)
    };

    if num_chunks <= 1 {
        let p = process_chunk(0)?;
        return Some(p.max(seed_floor));
    }
    let peak = (0..num_chunks)
        .into_par_iter()
        .try_fold(|| seed_floor, |acc, idx| Some(acc.max(process_chunk(idx)?)))
        .try_reduce(|| seed_floor, |a, b| Some(a.max(b)))?;
    Some(peak.max(seed_floor))
}

/// 在交错立体声缓冲上并行测量完整母带响度与真峰值（零整曲反交错分配，与 [`measure_master`] 逐位一致）。
#[must_use]
pub fn measure_master_interleaved(sample_rate: u32, samples: &[f32]) -> Option<MasterLoudness> {
    measure_master_interleaved_cancellable_at(
        sample_rate,
        samples,
        MASTERING_TRUE_PEAK_OVERSAMPLING,
        None,
    )
}

/// 与 [`measure_master_cancellable_at`] 逐位等价，但直接消费交错立体声切片（`L, R, L, R, ...`）。
#[must_use]
pub fn measure_master_interleaved_cancellable_at(
    sample_rate: u32,
    samples: &[f32],
    oversampling: TruePeakOversampling,
    cancel: Option<&AtomicBool>,
) -> Option<MasterLoudness> {
    let rate = sample_rate as f32;
    GatedLoudness::for_sample_rate(rate)?;
    if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
        return None;
    }
    let phases = oversampling.phases();
    let (scan, true_peak) = rayon::join(
        || {
            GatedLoudness::scan_interleaved_stereo_with_integrated_cancellable(
                rate, samples, cancel,
            )
        },
        || measure_interleaved_true_peak_linear(samples, phases, cancel),
    );
    let scan = scan?;
    let true_peak = true_peak?;
    Some(MasterLoudness {
        integrated_lufs: scan.integrated_lufs,
        loudness_range_lu: loudness_range_from_short_term(&scan.short_terms),
        max_momentary_lufs: scan.max_momentary_lufs,
        max_short_term_lufs: scan.max_short_term_lufs,
        true_peak_dbtp: amplitude_to_dbtp(true_peak),
        oversampling,
    })
}

/// 与 [`measure_master`] 相同, 但**显式指定**真峰值过采样倍数。
#[must_use]
pub fn measure_master_at(
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
    oversampling: TruePeakOversampling,
) -> Option<MasterLoudness> {
    measure_master_cancellable_at(sample_rate, left, right, oversampling, None)
}

/// 单声道真峰值分块并行的块大小（帧数；低于该值走单核避免调度开销）。
const TRUE_PEAK_PAR_CHUNK_FRAMES: usize = 65_536;
/// 32-tap FIR 多相核的前缀预热样本数（`TRUE_PEAK_TAPS - 1 = 31`），确保分块并行与顺序执行逐位等价。
const TRUE_PEAK_PREFIX_SAMPLES: usize = 31;

fn measure_channel_true_peak(
    samples: &[f32],
    phases: usize,
    shared_floor: &std::sync::atomic::AtomicU32,
    cancel: Option<&AtomicBool>,
) -> Option<f32> {
    let l1_bound = yeban_dsp::meter::true_peak_l1_bound(phases);
    if samples.len() < TRUE_PEAK_PAR_CHUNK_FRAMES {
        let cur_floor = f32::from_bits(shared_floor.load(Ordering::Relaxed));
        let whole_max = yeban_dsp::meter::scan_max_magnitude(samples);
        if whole_max * l1_bound <= cur_floor {
            return Some(cur_floor);
        }
        let mut detector = TruePeakDetector::with_oversampling(phases)
            .expect("TruePeakOversampling 的两档都必须被 yeban-dsp 支持");
        return detector.process_cancellable_with_shared_floor(samples, shared_floor, cancel);
    }
    let num_chunks = samples.len().div_ceil(TRUE_PEAK_PAR_CHUNK_FRAMES);
    (0..num_chunks)
        .into_par_iter()
        .try_fold(
            || f32::from_bits(shared_floor.load(Ordering::Relaxed)),
            |acc, chunk_idx| {
                if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
                    return None;
                }
                let start = chunk_idx * TRUE_PEAK_PAR_CHUNK_FRAMES;
                let end = (start + TRUE_PEAK_PAR_CHUNK_FRAMES).min(samples.len());
                let prefix_start = start.saturating_sub(TRUE_PEAK_PREFIX_SAMPLES);
                let cur_floor = acc.max(f32::from_bits(shared_floor.load(Ordering::Relaxed)));
                let chunk_max = yeban_dsp::meter::scan_max_magnitude(&samples[prefix_start..end]);
                if chunk_max * l1_bound <= cur_floor {
                    return Some(cur_floor);
                }
                let mut detector = TruePeakDetector::with_oversampling(phases)
                    .expect("TruePeakOversampling 的两档都必须被 yeban-dsp 支持");
                if start > prefix_start {
                    detector.seed_window(&samples[prefix_start..start]);
                }
                let chunk_peak = detector.process_cancellable_with_shared_floor(
                    &samples[start..end],
                    shared_floor,
                    cancel,
                )?;
                Some(cur_floor.max(chunk_peak))
            },
        )
        .try_reduce(|| 0.0f32, |a, b| Some(a.max(b)))
}

/// 与 [`measure_master_at`] 相同，但真峰值检测按块检查取消令牌
/// （T-FIX-2016184）。置位时返回 `None`。
#[must_use]
pub fn measure_master_cancellable_at(
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
    oversampling: TruePeakOversampling,
    cancel: Option<&AtomicBool>,
) -> Option<MasterLoudness> {
    let rate = sample_rate as f32;
    // 先校验采样率合法性，非法采样率直接返回 None，不启动并行任务
    GatedLoudness::for_sample_rate(rate)?;
    if cancel.is_some_and(|token| token.load(Ordering::Relaxed)) {
        return None;
    }

    let frames = left.len().min(right.len());
    let left_slice = &left[..frames];
    let right_slice = &right[..frames];
    let phases = oversampling.phases();

    let (scan, (left_peak, right_peak)) = rayon::join(
        || GatedLoudness::scan_stereo_with_integrated(rate, left_slice, right_slice),
        || {
            let (seed_l, seed_r) = rayon::join(
                || global_phase0_sample_peak(left_slice),
                || global_phase0_sample_peak(right_slice),
            );
            let seed_floor = seed_l.max(seed_r);
            let shared_floor = std::sync::atomic::AtomicU32::new(seed_floor.to_bits());
            let (pl, pr) = rayon::join(
                || measure_channel_true_peak(left_slice, phases, &shared_floor, cancel),
                || measure_channel_true_peak(right_slice, phases, &shared_floor, cancel),
            );
            (pl.map(|p| p.max(seed_floor)), pr.map(|p| p.max(seed_floor)))
        },
    );

    let scan = scan?;
    let true_peak = left_peak?.max(right_peak?);

    Some(MasterLoudness {
        integrated_lufs: scan.integrated_lufs,
        loudness_range_lu: loudness_range_from_short_term(&scan.short_terms),
        max_momentary_lufs: scan.max_momentary_lufs,
        max_short_term_lufs: scan.max_short_term_lufs,
        true_peak_dbtp: amplitude_to_dbtp(true_peak),
        oversampling,
    })
}

/// 按 **1 s 步进**采样 3 s 短时窗口的读数（LUFS）; 采样率不受支持 ⇒ `None`。
#[must_use]
pub fn short_term_values(sample_rate: u32, left: &[f32], right: &[f32]) -> Option<Vec<f32>> {
    let mut meter = GatedLoudness::for_sample_rate(sample_rate as f32)?;
    let step = (sample_rate as f32).round() as usize;
    if step == 0 {
        return None;
    }
    let frames = left.len().min(right.len());
    let mut short_terms = Vec::with_capacity(frames / step + 1);
    let mut start = 0usize;
    while start + step <= frames {
        let end = start + step;
        meter.add_stereo(&left[start..end], &right[start..end]);
        short_terms.push(meter.short_term_lufs());
        start = end;
    }
    if start < frames {
        meter.add_stereo(&left[start..frames], &right[start..frames]);
    }
    Some(short_terms)
}

/// 由 1 s 步进的短时值算 **LRA**（LU）; 没有任何值过门限 ⇒ `None`。
#[must_use]
pub fn loudness_range_from_short_term(values: &[f32]) -> Option<f32> {
    let mut gated: Vec<f32> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite() && f64::from(*value) > ABSOLUTE_GATE_LUFS)
        .collect();
    if gated.is_empty() {
        return None;
    }

    let mean_power = gated
        .iter()
        .map(|value| loudness_to_power(f64::from(*value)))
        .sum::<f64>()
        / gated.len() as f64;
    let relative_gate = LUFS_OFFSET_DB + 10.0 * libm::log10(mean_power) + LRA_RELATIVE_GATE_LU;
    gated.retain(|value| f64::from(*value) > relative_gate);
    if gated.is_empty() {
        return None;
    }

    gated.sort_by(f32::total_cmp);
    let low = percentile(&gated, 0.10);
    let high = percentile(&gated, 0.95);
    Some((high - low).max(0.0))
}

/// 排序后的切片上取**线性插值**百分位（R type 7 / numpy 默认）。
fn percentile(sorted: &[f32], fraction: f64) -> f32 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let rank = fraction * (sorted.len() - 1) as f64;
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    if lower == upper {
        return sorted[lower];
    }
    let weight = (rank - lower as f64) as f32;
    sorted[lower] + weight * (sorted[upper] - sorted[lower])
}

/// LUFS ⇒ 均方能量（BS.1770-4 的 `LUFS = −0.691 + 10·log10(z)` 反解）。
fn loudness_to_power(lufs: f64) -> f64 {
    libm::pow(10.0, (lufs - LUFS_OFFSET_DB) / 10.0)
}

/// 线性幅度 ⇒ dBTP。
fn amplitude_to_dbtp(amplitude: f32) -> f32 {
    if amplitude > 0.0 {
        20.0 * libm::log10f(amplitude)
    } else {
        f32::NEG_INFINITY
    }
}

/// 发行前五维质检单项状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreflightStatus {
    /// 符合工业级发行标准。
    Pass,
    /// 可发行但建议复核微调。
    Warn,
    /// 存在硬性发行风险（削波、严重反相、缺失采样或插件崩溃旁路）。
    Fail,
}

/// 发行前五维质检的单条检查项。
#[derive(Clone, Debug, PartialEq)]
pub struct ReleasePreflightCheck {
    /// 稳定检查项 ID（`true_peak` / `streaming_loudness` / `dc_and_silence` / `mono_compat` / `project_integrity`）。
    pub id: &'static str,
    /// 检查状态。
    pub status: PreflightStatus,
    /// 实测摘要与可执行建议。
    pub detail: String,
}

/// 工业级发行前五维体检报告（借鉴 HEMe 五环节交付标准）。
#[derive(Clone, Debug, PartialEq)]
pub struct ReleasePreflightReport {
    /// 整体结论（取五项中的最差状态）。
    pub overall: PreflightStatus,
    /// 实测母带响度与真峰值（若音频有效）。
    pub loudness: Option<MasterLoudness>,
    /// 预计在 −14 LUFS 流媒体平台（Spotify/B站/Apple Music）的响度压低量（dB，`<= 0.0`）。
    pub streaming_penalty_db: f32,
    /// 立体声 L/R 相关系数（`[-1.0, 1.0]`）。
    pub stereo_correlation: f32,
    /// 最大通道直流偏置（线性绝对值）。
    pub max_dc_offset: f32,
    /// 头部静音时长（秒）。
    pub leading_silence_sec: f32,
    /// 尾部静音时长（秒）。
    pub trailing_silence_sec: f32,
    /// 五项明细检查结果。
    pub checks: Vec<ReleasePreflightCheck>,
}

/// 对立体声母带缓冲执行“工业级发行前五维体检”：
/// 1. 真峰值上限（≤ −1.0 dBTP）
/// 2. 流媒体 −14 LUFS 响度惩罚与 LRA 动态范围
/// 3. 直流偏置（DC Offset）与首尾静音裁切提示
/// 4. 单声道兼容性（L/R 相位相关系数）
/// 5. 工程完整性（缺失采样数 / 崩溃旁路插件数）
#[must_use]
pub fn evaluate_release_preflight(
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
    missing_assets: usize,
    bypassed_crashed_plugins: usize,
) -> ReleasePreflightReport {
    let n = left.len().min(right.len());
    let sr = sample_rate.max(1) as f32;
    let loudness = if n > 0 {
        measure_master(sample_rate, &left[..n], &right[..n])
    } else {
        None
    };

    // 1. True Peak
    let tp_check = match loudness {
        Some(m) if m.true_peak_dbtp.is_finite() => {
            if m.true_peak_dbtp <= DEFAULT_TRUE_PEAK_CEILING_DBTP {
                ReleasePreflightCheck {
                    id: "true_peak",
                    status: PreflightStatus::Pass,
                    detail: format!("True Peak {:.2} dBTP (<= -1.0 dBTP)", m.true_peak_dbtp),
                }
            } else if m.true_peak_dbtp <= -0.1 {
                ReleasePreflightCheck {
                    id: "true_peak",
                    status: PreflightStatus::Warn,
                    detail: format!(
                        "True Peak {:.2} dBTP exceeds -1.0 dBTP streaming ceiling; AAC/Opus transcode may clip",
                        m.true_peak_dbtp
                    ),
                }
            } else {
                ReleasePreflightCheck {
                    id: "true_peak",
                    status: PreflightStatus::Fail,
                    detail: format!(
                        "True Peak {:.2} dBTP is clipping (> -0.1 dBTP); lower limiter ceiling to -1.0 dBTP",
                        m.true_peak_dbtp
                    ),
                }
            }
        }
        _ => ReleasePreflightCheck {
            id: "true_peak",
            status: PreflightStatus::Warn,
            detail: "Audio buffer is silent or empty".to_owned(),
        },
    };

    // 2. Streaming loudness & penalty
    let streaming_penalty_db = match loudness {
        Some(m) if m.integrated_lufs.is_finite() => {
            (STREAMING_TARGET_LUFS - m.integrated_lufs).min(0.0)
        }
        _ => 0.0,
    };
    let loud_check = match loudness {
        Some(m) if m.integrated_lufs.is_finite() => {
            let lra_note = m
                .loudness_range_lu
                .map(|r| format!(", LRA {r:.1} LU"))
                .unwrap_or_default();
            if m.integrated_lufs > -7.0 {
                ReleasePreflightCheck {
                    id: "streaming_loudness",
                    status: PreflightStatus::Warn,
                    detail: format!(
                        "Integrated {:.1} LUFS{lra_note}; -14 LUFS platforms will turn down by {:.1} dB",
                        m.integrated_lufs, streaming_penalty_db
                    ),
                }
            } else if m.integrated_lufs < -22.0 {
                ReleasePreflightCheck {
                    id: "streaming_loudness",
                    status: PreflightStatus::Warn,
                    detail: format!(
                        "Integrated {:.1} LUFS{lra_note} is quiet for streaming (-14 LUFS target)",
                        m.integrated_lufs
                    ),
                }
            } else {
                ReleasePreflightCheck {
                    id: "streaming_loudness",
                    status: PreflightStatus::Pass,
                    detail: format!(
                        "Integrated {:.1} LUFS{lra_note} (-14 LUFS delta {:.1} dB)",
                        m.integrated_lufs, streaming_penalty_db
                    ),
                }
            }
        }
        _ => ReleasePreflightCheck {
            id: "streaming_loudness",
            status: PreflightStatus::Warn,
            detail: "Integrated loudness unmeasurable".to_owned(),
        },
    };

    // 3 & 4. Fused single-pass (Rayon-parallel on long buffers): DC offset + silence bounds + L/R correlation
    let silence_thresh = 1e-4f32; // -80 dBFS
    const CHUNK_LEN: usize = 65_536;
    let (sum_l, sum_r, dot, energy_l, energy_r, first_active, last_active) = if n >= CHUNK_LEN * 2 {
        left[..n]
            .par_chunks(CHUNK_LEN)
            .zip(right[..n].par_chunks(CHUNK_LEN))
            .enumerate()
            .map(|(chunk_idx, (cl, cr))| {
                let base = chunk_idx * CHUNK_LEN;
                let mut sl = 0.0f64;
                let mut sr_acc = 0.0f64;
                let mut d = 0.0f64;
                let mut el = 0.0f64;
                let mut er = 0.0f64;
                let mut fa: Option<usize> = None;
                let mut la = 0usize;
                for (j, (&l, &r)) in cl.iter().zip(cr.iter()).enumerate() {
                    let lf = f64::from(l);
                    let rf = f64::from(r);
                    sl += lf;
                    sr_acc += rf;
                    d += lf * rf;
                    el += lf * lf;
                    er += rf * rf;
                    if l.abs() > silence_thresh || r.abs() > silence_thresh {
                        let abs_idx = base + j;
                        if fa.is_none() {
                            fa = Some(abs_idx);
                        }
                        la = abs_idx;
                    }
                }
                (sl, sr_acc, d, el, er, fa, la)
            })
            .reduce(
                || (0.0, 0.0, 0.0, 0.0, 0.0, None, 0),
                |a, b| {
                    let fa = match (a.5, b.5) {
                        (Some(x), Some(y)) => Some(x.min(y)),
                        (Some(x), None) | (None, Some(x)) => Some(x),
                        (None, None) => None,
                    };
                    let la = match (a.5, b.5) {
                        (Some(_), Some(_)) => a.6.max(b.6),
                        (Some(_), None) => a.6,
                        (None, Some(_)) => b.6,
                        (None, None) => 0,
                    };
                    (
                        a.0 + b.0,
                        a.1 + b.1,
                        a.2 + b.2,
                        a.3 + b.3,
                        a.4 + b.4,
                        fa,
                        la,
                    )
                },
            )
    } else {
        let mut sl = 0.0f64;
        let mut sr_acc = 0.0f64;
        let mut d = 0.0f64;
        let mut el = 0.0f64;
        let mut er = 0.0f64;
        let mut fa: Option<usize> = None;
        let mut la = 0usize;
        for i in 0..n {
            let l = left[i];
            let r = right[i];
            let lf = f64::from(l);
            let rf = f64::from(r);
            sl += lf;
            sr_acc += rf;
            d += lf * rf;
            el += lf * lf;
            er += rf * rf;
            if l.abs() > silence_thresh || r.abs() > silence_thresh {
                if fa.is_none() {
                    fa = Some(i);
                }
                la = i;
            }
        }
        (sl, sr_acc, d, el, er, fa, la)
    };
    let dc_l = if n > 0 {
        (sum_l / n as f64).abs() as f32
    } else {
        0.0
    };
    let dc_r = if n > 0 {
        (sum_r / n as f64).abs() as f32
    } else {
        0.0
    };
    let max_dc_offset = dc_l.max(dc_r);
    let leading_silence_sec = first_active.unwrap_or(n) as f32 / sr;
    let trailing_silence_sec = if first_active.is_some() {
        (n.saturating_sub(last_active + 1)) as f32 / sr
    } else {
        n as f32 / sr
    };
    let dc_check = if max_dc_offset > 0.01 {
        ReleasePreflightCheck {
            id: "dc_and_silence",
            status: PreflightStatus::Fail,
            detail: format!(
                "High DC offset ({max_dc_offset:.4}); insert 20-30 Hz HPF on master. Silence: head {leading_silence_sec:.2}s / tail {trailing_silence_sec:.2}s"
            ),
        }
    } else if max_dc_offset > 0.002 || leading_silence_sec > 2.0 || trailing_silence_sec > 5.0 {
        ReleasePreflightCheck {
            id: "dc_and_silence",
            status: PreflightStatus::Warn,
            detail: format!(
                "DC offset {max_dc_offset:.4}; head silence {leading_silence_sec:.2}s / tail silence {trailing_silence_sec:.2}s (consider trimming)"
            ),
        }
    } else {
        ReleasePreflightCheck {
            id: "dc_and_silence",
            status: PreflightStatus::Pass,
            detail: format!(
                "DC offset {max_dc_offset:.4}; head {leading_silence_sec:.2}s / tail {trailing_silence_sec:.2}s"
            ),
        }
    };
    let denom = (energy_l * energy_r).sqrt();
    let stereo_correlation = if denom > 1e-12 {
        (dot / denom).clamp(-1.0, 1.0) as f32
    } else {
        1.0
    };
    let mono_check = if stereo_correlation < 0.0 {
        ReleasePreflightCheck {
            id: "mono_compat",
            status: PreflightStatus::Fail,
            detail: format!(
                "Negative stereo correlation ({stereo_correlation:.2}); severe mono phase cancellation"
            ),
        }
    } else if stereo_correlation < 0.25 {
        ReleasePreflightCheck {
            id: "mono_compat",
            status: PreflightStatus::Warn,
            detail: format!(
                "Low stereo correlation ({stereo_correlation:.2}); verify mono playback and mono-make <120 Hz"
            ),
        }
    } else {
        ReleasePreflightCheck {
            id: "mono_compat",
            status: PreflightStatus::Pass,
            detail: format!("Stereo correlation {stereo_correlation:.2} (mono-compatible)"),
        }
    };

    // 5. Project integrity
    let integrity_check = if missing_assets > 0 || bypassed_crashed_plugins > 0 {
        ReleasePreflightCheck {
            id: "project_integrity",
            status: PreflightStatus::Fail,
            detail: format!(
                "{missing_assets} missing sample asset(s), {bypassed_crashed_plugins} crashed/auto-bypassed plugin(s)"
            ),
        }
    } else {
        ReleasePreflightCheck {
            id: "project_integrity",
            status: PreflightStatus::Pass,
            detail: "All sample assets resolved and no crashed plugins".to_owned(),
        }
    };

    let checks = vec![tp_check, loud_check, dc_check, mono_check, integrity_check];
    let overall = checks
        .iter()
        .fold(PreflightStatus::Pass, |acc, c| match (acc, c.status) {
            (PreflightStatus::Fail, _) | (_, PreflightStatus::Fail) => PreflightStatus::Fail,
            (PreflightStatus::Warn, _) | (_, PreflightStatus::Warn) => PreflightStatus::Warn,
            _ => PreflightStatus::Pass,
        });

    ReleasePreflightReport {
        overall,
        loudness,
        streaming_penalty_db,
        stereo_correlation,
        max_dc_offset,
        leading_silence_sec,
        trailing_silence_sec,
        checks,
    }
}

/// 短视频与流媒体衍生版本变速预设（Varispeed：变速同步变调 + 可选氛围混响 + 副歌切片）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VarispeedExportOptions {
    /// 播放速率倍率（`1.0` 原速，`1.15` Sped-Up / Nightcore，`0.85` Slowed）。
    pub speed_ratio: f32,
    /// 可选附加大厅混响干湿比（`0.0..=0.6`，Slowed + Reverb 常用 `0.25`）。
    pub reverb_wet: f32,
    /// 可选切片起点（秒，None 表示从头开始）。
    pub slice_start_sec: Option<f32>,
    /// 可选切片时长（秒，如 `15.0` 或 `30.0` 短视频 Hook，None 表示全长）。
    pub slice_duration_sec: Option<f32>,
}

impl VarispeedExportOptions {
    /// 经典 Sped-Up（+15% 变速变调，无额外混响）。
    #[must_use]
    pub const fn sped_up() -> Self {
        Self {
            speed_ratio: 1.15,
            reverb_wet: 0.0,
            slice_start_sec: None,
            slice_duration_sec: None,
        }
    }

    /// 经典 Slowed + Reverb（-15% 变速变调 + 25% 空间混响）。
    #[must_use]
    pub const fn slowed_reverb() -> Self {
        Self {
            speed_ratio: 0.85,
            reverb_wet: 0.25,
            slice_start_sec: None,
            slice_duration_sec: None,
        }
    }

    /// 30 秒短视频副歌 Hook 切片。
    #[must_use]
    pub const fn short_hook_30s(start_sec: f32) -> Self {
        Self {
            speed_ratio: 1.0,
            reverb_wet: 0.0,
            slice_start_sec: Some(start_sec),
            slice_duration_sec: Some(30.0),
        }
    }
}

/// 8 阶 Butterworth 低通预滤波器（4 级二阶 DF-II 转置 biquad，`f64` 内部状态），
/// 用于 `render_varispeed_derivative` 在加速抽取前抑制奈奎斯特折返混叠。
fn apply_butterworth8_lowpass(input: &[f32], sample_rate: f64, cutoff_hz: f64) -> Vec<f32> {
    const BUTTERWORTH8_Q: [f64; 4] = [0.5097955791, 0.6013448869, 0.8999762231, 2.5629154477];
    let fc = cutoff_hz.clamp(20.0, 0.46 * sample_rate);
    let w0 = 2.0 * std::f64::consts::PI * fc / sample_rate;
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let mut coeffs = [(0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64); 4];
    for (i, &q) in BUTTERWORTH8_Q.iter().enumerate() {
        let alpha = sin_w0 / (2.0 * q);
        let inv_a0 = 1.0 / (1.0 + alpha);
        let b0 = (1.0 - cos_w0) * 0.5 * inv_a0;
        let b1 = (1.0 - cos_w0) * inv_a0;
        let b2 = b0;
        let a1 = (-2.0 * cos_w0) * inv_a0;
        let a2 = (1.0 - alpha) * inv_a0;
        coeffs[i] = (b0, b1, b2, a1, a2);
    }
    let mut z1 = [0.0f64; 4];
    let mut z2 = [0.0f64; 4];
    let mut out = Vec::with_capacity(input.len());
    for &x in input {
        let mut y = f64::from(x);
        for s in 0..4 {
            let (b0, b1, b2, a1, a2) = coeffs[s];
            let next = b0 * y + z1[s];
            z1[s] = b1 * y - a1 * next + z2[s];
            z2[s] = b2 * y - a2 * next;
            y = next;
        }
        out.push(y as f32);
    }
    out
}

/// 对立体声母带执行离线 Varispeed（三次 Hermite 重采样）+ 可选 Schroeder 氛围混响 + 可选 Hook 切片与淡入淡出。
#[must_use]
pub fn render_varispeed_derivative(
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
    options: VarispeedExportOptions,
) -> (Vec<f32>, Vec<f32>) {
    let n = left.len().min(right.len());
    if n == 0 {
        return (Vec::new(), Vec::new());
    }
    let sr = sample_rate.max(1) as f32;
    let start_frame = options
        .slice_start_sec
        .map(|s| ((s.max(0.0) * sr) as usize).min(n))
        .unwrap_or(0);
    let end_frame = options
        .slice_duration_sec
        .map(|d| (start_frame + (d.max(0.0) * sr) as usize).min(n))
        .unwrap_or(n);
    if end_frame <= start_frame {
        return (Vec::new(), Vec::new());
    }
    let raw_l = &left[start_frame..end_frame];
    let raw_r = &right[start_frame..end_frame];
    let ratio = if options.speed_ratio.is_finite() {
        options.speed_ratio.clamp(0.5, 2.0)
    } else {
        1.0
    };

    // 加速抽取（ratio > 1.0）前执行 8 阶 Butterworth 抗混叠低通预滤波，防止高于 sr/(2*ratio) 的高频折返产生金属混叠声。
    let (filtered_l, filtered_r);
    let (src_l, src_r): (&[f32], &[f32]) = if ratio > 1.0001 {
        let cutoff_hz = 0.435 * f64::from(sr) / f64::from(ratio);
        let sr_f64 = f64::from(sr);
        let (fl, fr) = if raw_l.len() >= 32_768 {
            rayon::join(
                || apply_butterworth8_lowpass(raw_l, sr_f64, cutoff_hz),
                || apply_butterworth8_lowpass(raw_r, sr_f64, cutoff_hz),
            )
        } else {
            (
                apply_butterworth8_lowpass(raw_l, sr_f64, cutoff_hz),
                apply_butterworth8_lowpass(raw_r, sr_f64, cutoff_hz),
            )
        };
        filtered_l = fl;
        filtered_r = fr;
        (&filtered_l, &filtered_r)
    } else {
        (raw_l, raw_r)
    };

    let out_len = ((src_l.len() as f64) / f64::from(ratio)).round().max(1.0) as usize;
    let mut out_l = vec![0.0f32; out_len];
    let mut out_r = vec![0.0f32; out_len];

    #[inline]
    fn hermite(buf: &[f32], pos: f64) -> f32 {
        let i1 = pos.floor() as isize;
        let t = (pos - i1 as f64) as f32;
        let max_idx = buf.len() - 1;
        let sample_at = |idx: isize| -> f32 {
            if idx <= 0 {
                buf[0]
            } else if (idx as usize) >= max_idx {
                buf[max_idx]
            } else {
                buf[idx as usize]
            }
        };
        let y0 = sample_at(i1 - 1);
        let y1 = sample_at(i1);
        let y2 = sample_at(i1 + 1);
        let y3 = sample_at(i1 + 2);
        let c0 = y1;
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * t + c2) * t + c1) * t + c0
    }

    let ratio_f64 = f64::from(ratio);
    if out_len >= 65_536 {
        out_l
            .par_iter_mut()
            .zip(out_r.par_iter_mut())
            .enumerate()
            .for_each(|(i, (ol, or))| {
                let pos = (i as f64) * ratio_f64;
                *ol = hermite(src_l, pos);
                *or = hermite(src_r, pos);
            });
    } else {
        for i in 0..out_len {
            let pos = (i as f64) * ratio_f64;
            out_l[i] = hermite(src_l, pos);
            out_r[i] = hermite(src_r, pos);
        }
    }

    // Optional lush ambient reverb for Slowed + Reverb
    let wet = if options.reverb_wet.is_finite() {
        options.reverb_wet.clamp(0.0, 0.6)
    } else {
        0.0
    };
    if wet > 1e-4 {
        let mut rev = yeban_dsp::reverb::Reverb::new();
        rev.set_sample_rate(sr);
        rev.set_params(yeban_dsp::reverb::ReverbParams {
            size: 0.85,
            damp: 0.35,
            mix: wet,
            width: 0.9,
            ..yeban_dsp::reverb::ReverbParams::default()
        });
        rev.process(&mut out_l, &mut out_r);
    }

    // 10 ms edge fade on sliced hooks to avoid clicks
    if options.slice_start_sec.is_some() || options.slice_duration_sec.is_some() {
        let fade = ((0.01 * sr) as usize).min(out_len / 4);
        for i in 0..fade {
            let g = i as f32 / fade.max(1) as f32;
            out_l[i] *= g;
            out_r[i] *= g;
            let tail = out_len - 1 - i;
            out_l[tail] *= g;
            out_r[tail] *= g;
        }
    }

    (out_l, out_r)
}

#[cfg(test)]
mod interleaved_true_peak_tests {
    use super::*;

    #[test]
    fn streaming_interleaved_true_peak_matches_full_deinterleaved_master_scan() {
        let frames = 9000usize;
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        let mut interleaved = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let l =
                0.65 * (2.0 * std::f32::consts::PI * 12000.0 * (i as f32) / 48000.0 + 0.785).sin();
            let r = 0.55 * (2.0 * std::f32::consts::PI * 1000.0 * (i as f32) / 48000.0).sin();
            left.push(l);
            right.push(r);
            interleaved.push(l);
            interleaved.push(r);
        }
        let full = measure_master_cancellable(48_000, &left, &right, None)
            .expect("full master measurement succeeds");
        let stream = measure_interleaved_true_peak_cancellable(48_000, &interleaved, None)
            .expect("streaming true peak succeeds");
        assert!(
            (full.true_peak_dbtp - stream).abs() < 1e-4,
            "streaming true peak {stream} must match full scan {}",
            full.true_peak_dbtp
        );
    }

    #[test]
    fn release_preflight_catches_clipping_phase_dc_and_integrity() {
        let sr = 48_000u32;
        let n = 48_000usize;
        // Healthy stereo sine at -12 dBFS
        let mut l = Vec::with_capacity(n);
        let mut r = Vec::with_capacity(n);
        for i in 0..n {
            let s = 0.25 * (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / sr as f32).sin();
            l.push(s);
            r.push(s);
        }
        let ok = evaluate_release_preflight(sr, &l, &r, 0, 0);
        assert_eq!(
            ok.overall,
            PreflightStatus::Pass,
            "healthy signal should pass: {:?}",
            ok.checks
        );
        assert!(ok.stereo_correlation > 0.99);

        // Broken signal: anti-phase + DC offset + missing asset
        let l_bad: Vec<f32> = l.iter().map(|v| v + 0.05).collect();
        let r_bad: Vec<f32> = r.iter().map(|v| -v).collect();
        let bad = evaluate_release_preflight(sr, &l_bad, &r_bad, 2, 1);
        assert_eq!(bad.overall, PreflightStatus::Fail);
        assert!(
            bad.checks
                .iter()
                .any(|c| c.id == "dc_and_silence" && c.status == PreflightStatus::Fail)
        );
        assert!(
            bad.checks
                .iter()
                .any(|c| c.id == "mono_compat" && c.status == PreflightStatus::Fail)
        );
        assert!(
            bad.checks
                .iter()
                .any(|c| c.id == "project_integrity" && c.status == PreflightStatus::Fail)
        );
    }

    #[test]
    fn varispeed_derivative_produces_expected_length_and_slice() {
        let sr = 48_000u32;
        let n = 48_000usize * 2; // 2 seconds
        let l: Vec<f32> = (0..n)
            .map(|i| 0.3 * (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / sr as f32).sin())
            .collect();
        let r = l.clone();

        let (fast_l, fast_r) =
            render_varispeed_derivative(sr, &l, &r, VarispeedExportOptions::sped_up());
        assert_eq!(fast_l.len(), fast_r.len());
        assert!(fast_l.len() < n && fast_l.len() > (n * 80 / 100));

        let (slow_l, _) =
            render_varispeed_derivative(sr, &l, &r, VarispeedExportOptions::slowed_reverb());
        assert!(slow_l.len() > n);

        let (hook_l, _) = render_varispeed_derivative(
            sr,
            &l,
            &r,
            VarispeedExportOptions {
                speed_ratio: 1.0,
                reverb_wet: 0.0,
                slice_start_sec: Some(0.5),
                slice_duration_sec: Some(1.0),
            },
        );
        assert_eq!(hook_l.len(), 48_000);
    }
}

/// 发行音质/有损编码目标（对应 HEMRecords《什么是「音质」？听歌网站的会员到底怎么选？》）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecQualityTarget {
    /// 无损 FLAC / ALAC / WAV（推荐 True Peak ≤ -0.3 dBTP）。
    LosslessFlac,
    /// AAC 256 kbps（Apple Music / 常规流媒体，推荐 True Peak ≤ -1.0 dBTP 防编码过冲）。
    Aac256,
    /// MP3 320 kbps（传统有损编码，推荐 True Peak ≤ -1.5 dBTP 防高频预回声与削波）。
    Mp3320,
    /// Opus 160 kbps（YouTube / 现代低码率流媒体，推荐 True Peak ≤ -1.0 dBTP）。
    Opus160,
}

impl CodecQualityTarget {
    /// 目标编码推荐的安全 True Peak 上限（dBTP）。
    #[must_use]
    pub const fn recommended_max_true_peak_dbtp(self) -> f32 {
        match self {
            Self::LosslessFlac => -0.3,
            Self::Aac256 | Self::Opus160 => -1.0,
            Self::Mp3320 => -1.5,
        }
    }

    /// 目标编码的典型上限有效带宽（Hz，超过该频段的超高频能量在有损编码中会被截断）。
    #[must_use]
    pub const fn effective_bandwidth_hz(self) -> u32 {
        match self {
            Self::LosslessFlac => 22_050,
            Self::Aac256 => 19_500,
            Self::Mp3320 => 20_000,
            Self::Opus160 => 20_000,
        }
    }
}

/// 有损/无损编码转码余量评估报告。
#[derive(Clone, Debug, PartialEq)]
pub struct CodecHeadroomReport {
    /// 评估目标格式。
    pub target: CodecQualityTarget,
    /// 实测真实峰值（dBTP）。
    pub measured_true_peak_dbtp: f32,
    /// 推荐上限（dBTP）。
    pub recommended_max_dbtp: f32,
    /// 相对推荐上限的余量（dB；负值表示有损转码存在采样间过冲削波风险）。
    pub headroom_margin_db: f32,
    /// 是否存在编码过冲风险。
    pub clipping_risk: bool,
    /// 可执行建议。
    pub recommendation: String,
}

/// 根据母带响度指标评估目标发行格式的转码防削波余量（零分配音频扫描，直接复用 [`MasterLoudness`]）。
#[must_use]
pub fn evaluate_codec_headroom(
    loudness: &MasterLoudness,
    target: CodecQualityTarget,
) -> CodecHeadroomReport {
    let max_dbtp = target.recommended_max_true_peak_dbtp();
    let measured = loudness.true_peak_dbtp;
    if !measured.is_finite() {
        let is_silence = measured.is_sign_negative() && measured.is_infinite();
        return CodecHeadroomReport {
            target,
            measured_true_peak_dbtp: measured,
            recommended_max_dbtp: max_dbtp,
            headroom_margin_db: 0.0,
            clipping_risk: false,
            recommendation: if is_silence {
                "Digital silence detected; no transcoding clipping risk.".to_owned()
            } else {
                "True peak reading unavailable (non-finite); re-measure before release.".to_owned()
            },
        };
    }
    let margin = max_dbtp - measured;
    let clipping_risk = margin < 0.0;
    let recommendation = if clipping_risk {
        format!(
            "True peak {measured:.2} dBTP exceeds {max_dbtp:.1} dBTP target by {:.2} dB; lower limiter ceiling to avoid lossy transcoding clipping.",
            -margin
        )
    } else {
        format!(
            "True peak {measured:.2} dBTP leaves +{margin:.2} dB safe headroom below {max_dbtp:.1} dBTP."
        )
    };
    CodecHeadroomReport {
        target,
        measured_true_peak_dbtp: measured,
        recommended_max_dbtp: max_dbtp,
        headroom_margin_db: margin,
        clipping_risk,
        recommendation,
    }
}

/// 一次性评估四种主流发行格式（FLAC / AAC 256 / MP3 320 / Opus 160）的转码防削波余量。
#[must_use]
pub fn evaluate_all_codec_headrooms(loudness: &MasterLoudness) -> [CodecHeadroomReport; 4] {
    [
        evaluate_codec_headroom(loudness, CodecQualityTarget::LosslessFlac),
        evaluate_codec_headroom(loudness, CodecQualityTarget::Aac256),
        evaluate_codec_headroom(loudness, CodecQualityTarget::Mp3320),
        evaluate_codec_headroom(loudness, CodecQualityTarget::Opus160),
    ]
}

#[cfg(test)]
mod codec_headroom_tests {
    use super::*;

    #[test]
    fn codec_headroom_flags_hot_master_for_mp3_and_passes_lossless() {
        let m = MasterLoudness {
            integrated_lufs: -9.5,
            loudness_range_lu: Some(5.5),
            max_momentary_lufs: -7.0,
            max_short_term_lufs: -8.0,
            true_peak_dbtp: -0.6,
            oversampling: TruePeakOversampling::Eight,
        };
        let flac = evaluate_codec_headroom(&m, CodecQualityTarget::LosslessFlac);
        assert!(!flac.clipping_risk);
        let aac = evaluate_codec_headroom(&m, CodecQualityTarget::Aac256);
        assert!(aac.clipping_risk);
        let mp3 = evaluate_codec_headroom(&m, CodecQualityTarget::Mp3320);
        assert!(mp3.clipping_risk);
        assert!(mp3.headroom_margin_db < aac.headroom_margin_db);
    }

    #[test]
    fn varispeed_speedup_suppresses_ultrasonic_aliasing_and_preserves_passband() {
        let sr = 48_000u32;
        let n = sr as usize; // 1 second
        let hi_freq = 18_000.0f32; // > 24000 / 1.75 = 13714 Hz (would fold back without AA filter)
        let lo_freq = 1_000.0f32;
        let hi_buf: Vec<f32> = (0..n)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * hi_freq * i as f32 / sr as f32).sin())
            .collect();
        let lo_buf: Vec<f32> = (0..n)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * lo_freq * i as f32 / sr as f32).sin())
            .collect();

        let opts = VarispeedExportOptions {
            speed_ratio: 1.75,
            reverb_wet: 0.0,
            slice_start_sec: None,
            slice_duration_sec: None,
        };
        let (hi_out, _) = render_varispeed_derivative(sr, &hi_buf, &hi_buf, opts);
        let (lo_out, _) = render_varispeed_derivative(sr, &lo_buf, &lo_buf, opts);

        // Skip initial 2048 samples of filter transient
        let rms = |s: &[f32]| -> f64 {
            let body = &s[2048..s.len().saturating_sub(256)];
            let sum_sq: f64 = body.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
            (sum_sq / body.len().max(1) as f64).sqrt()
        };
        let in_rms = rms(&hi_buf);
        let hi_attenuation_db = 20.0 * (rms(&hi_out) / in_rms).log10();
        let lo_delta_db = 20.0 * (rms(&lo_out) / in_rms).log10();

        assert!(
            hi_attenuation_db < -24.0,
            "18 kHz @ 1.75x speedup should be attenuated > 24 dB, got {hi_attenuation_db:.2} dB"
        );
        assert!(
            lo_delta_db.abs() < 0.5,
            "1 kHz passband @ 1.75x speedup should stay within 0.5 dB, got {lo_delta_db:.2} dB"
        );
    }
    #[test]
    fn integrated_loudness_servo_with_brickwall_limiter_hits_target_on_high_crest_signal() {
        let sr = 48_000u32;
        let frames = sr as usize * 2;
        let mut left = vec![0.0_f32; frames];
        let mut right = vec![0.0_f32; frames];
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let bed = 0.06 * libm::sinf(2.0 * core::f32::consts::PI * 220.0 * t);
            let burst_pos = i % (sr as usize / 4);
            let transient = if burst_pos < 240 {
                let env = 1.0 - (burst_pos as f32 / 240.0);
                0.55 * env * libm::sinf(2.0 * core::f32::consts::PI * 1000.0 * t)
            } else {
                0.0
            };
            left[i] = bed + transient;
            right[i] = bed + transient;
        }
        let mut l_nolim = left.clone();
        let mut r_nolim = right.clone();
        let nolim = ExportPreset::new(Some(-14.0), Some(-1.0))
            .apply(sr, &mut l_nolim, &mut r_nolim)
            .expect("nolim");
        assert!(
            nolim.target_shortfall_db.is_some(),
            "high-crest signal should miss without limiter"
        );

        let mut l_lim = left;
        let mut r_lim = right;
        let outcome = ExportPreset::new(Some(-14.0), Some(-1.0))
            .with_limiter(Some(LimiterParams {
                threshold_db: -1.0,
                ceiling_db: -1.0,
                release_ms: 60.0,
                lookahead: 48.0,
                true_peak: 1.0,
            }))
            .apply(sr, &mut l_lim, &mut r_lim)
            .expect("with limiter");
        assert!(
            (outcome.after.integrated_lufs - (-14.0)).abs() <= LOUDNESS_TARGET_TOLERANCE_LU,
            "expected -14.0 ± 0.5 LUFS, got {} LUFS",
            outcome.after.integrated_lufs
        );
        assert!(
            outcome.after.true_peak_dbtp <= -0.95,
            "expected true peak <= -1.0 dBTP, got {} dBTP",
            outcome.after.true_peak_dbtp
        );
        assert!(outcome.target_shortfall_db.is_none());
        assert!(outcome.crest_reduction_db > 1.0);
    }
}
