//! 母带软削波器（Clipper）：软膝削波 + 过采样抗混叠。

use crate::math::{db_to_gain, finite_or_zero};
use crate::oversample::{OS_LATENCY, Oversampler2x};
use crate::smoothing::ParamSmoother;

/// 分块帧数（`process` 内部按此分块，缓冲在 `configure` 按它分配）。
pub const CLIPPER_CHUNK_FRAMES: usize = 1024;

/// 削波器参数（用户域：dB / 比值 / 倍数）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipperParams {
    /// 输入驱动（dB，0..=24）。缺省 0 dB（仅按 ceiling 限幅）；母带 `masteringClipper` 的缺省驱动另为 +6 dB。
    pub drive_db: f32,
    /// 削波渐近线（dBFS，−6..=0）。缺省 −1 dB，与 limiter 天花板对齐。
    pub ceiling_db: f32,
    /// 软膝宽度（dB，0..=6）。0 = 近硬削；6 = 膝起点在 ceiling 之下 6 dB。
    pub knee_db: f32,
    /// 干湿比（0..=1）。缺省 1（全湿）。
    pub mix: f32,
    /// 过采样倍数（1 / 2 / 4 / 8）。缺省 4。
    pub oversample: f32,
    /// 削波曲线：`0.0` = 指数软膝（缺省），`1.0` = 全幅 `tanh`（`ceiling * tanh(v / ceiling)`），`2.0` = 膝点 `tanh`（膝点以下线性、以上 `tanh` 渐近至 ceiling，保峰值因子）。
    pub curve: f32,
    /// 输出 trim / makeup（dB，−24..=24，缺省 0）：干湿混合后统一补偿，不改变削波曲线本身。
    pub trim_db: f32,
}

impl ClipperParams {
    /// 指数软膝曲线（缺省）。
    pub const CURVE_SOFT_KNEE: f32 = 0.0;
    /// 双曲正切（`tanh`）全幅软削波曲线。
    pub const CURVE_TANH: f32 = 1.0;
    /// 膝点门控 `tanh` 软削波曲线（膝点以下线性保瞬态与峰值因子，以上 `tanh` 渐近至 ceiling）。
    pub const CURVE_TANH_KNEE: f32 = 2.0;

    /// 缺省参数。
    pub const DEFAULT: Self = Self {
        drive_db: 0.0,
        ceiling_db: -1.0,
        knee_db: 3.0,
        mix: 1.0,
        oversample: 4.0,
        curve: Self::CURVE_SOFT_KNEE,
        trim_db: 0.0,
    };

    /// 缺省参数。
    #[must_use]
    pub const fn new() -> Self {
        Self::DEFAULT
    }

    /// 钳制到合法域；非有限值回落缺省；过采样吸附到最近的 1/2/4/8（对数中点）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let finite_or = |value: f32, fallback: f32, low: f32, high: f32| {
            if value.is_finite() {
                value.clamp(low, high)
            } else {
                fallback
            }
        };
        let oversample = if !self.oversample.is_finite() {
            Self::DEFAULT.oversample
        } else if self.oversample < std::f32::consts::SQRT_2 {
            1.0
        } else if self.oversample < 2.0 * std::f32::consts::SQRT_2 {
            2.0
        } else if self.oversample < 4.0 * std::f32::consts::SQRT_2 {
            4.0
        } else {
            8.0
        };
        Self {
            drive_db: finite_or(self.drive_db, Self::DEFAULT.drive_db, 0.0, 24.0),
            ceiling_db: finite_or(self.ceiling_db, Self::DEFAULT.ceiling_db, -6.0, 0.0),
            knee_db: finite_or(self.knee_db, Self::DEFAULT.knee_db, 0.0, 6.0),
            mix: finite_or(self.mix, Self::DEFAULT.mix, 0.0, 1.0),
            oversample,
            curve: if !self.curve.is_finite() || self.curve < 0.5 {
                Self::CURVE_SOFT_KNEE
            } else if self.curve < 1.5 {
                Self::CURVE_TANH
            } else {
                Self::CURVE_TANH_KNEE
            },
            trim_db: finite_or(self.trim_db, Self::DEFAULT.trim_db, -24.0, 24.0),
        }
    }

    /// 过采样级数（0 = 1×，1 = 2×，2 = 4×，3 = 8×）。
    #[must_use]
    pub fn oversample_stages(self) -> usize {
        match self.sanitised().oversample as u32 {
            1 => 0,
            2 => 1,
            4 => 2,
            _ => 3,
        }
    }

    /// 过采样抗混叠滤波器往返引入的群延迟（帧；`mix == 0` 或 1× 恒为 0）[P1-10]。
    #[must_use]
    pub fn latency_frames(self) -> u32 {
        let params = self.sanitised();
        if params.is_identity() {
            return 0;
        }
        let stages = params.oversample_stages();
        if stages == 0 {
            return 0;
        }
        let denom = 1u32 << stages;
        let numerator = 2 * OS_LATENCY as u32 * (denom - 1);
        (numerator + denom / 2) / denom
    }

    /// 本参数是否**恒等**（`mix == 0` ⇒ 全干直通，运行态不建器件）。
    #[must_use]
    pub fn is_identity(self) -> bool {
        self.sanitised().mix == 0.0
    }
}

impl Default for ClipperParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 纯曲线（无过采样、无干湿）：驱动 + 软膝渐近削波。
#[must_use]
pub fn clipper_shape(params: ClipperParams, x: f32) -> f32 {
    let params = params.sanitised();
    let v = finite_or_zero(x) * db_to_gain(params.drive_db);
    let ceiling = db_to_gain(params.ceiling_db);
    if params.curve >= 0.5 && params.curve < 1.5 {
        return ceiling * crate::math::fast_tanh_pade76(v / ceiling);
    }
    let a = v.abs();
    if a <= 0.0 {
        return 0.0;
    }
    let knee_start = ceiling * db_to_gain(-params.knee_db);
    if a <= knee_start {
        return v;
    }
    if params.knee_db <= 0.0 {
        return ceiling.copysign(v);
    }
    let width = ceiling - knee_start;
    let shaped = if params.curve >= 1.5 {
        knee_start + width * crate::math::fast_tanh_pade76((a - knee_start) / width)
    } else {
        knee_start + width * (1.0 - libm::expf(-(a - knee_start) / width))
    };
    shaped.copysign(v)
}

/// 曲线 + 干湿（无过采样）：`oversample = 1` 的 `process` 与本函数逐位一致。
#[must_use]
pub fn clipper_shape_mixed(params: ClipperParams, x: f32) -> f32 {
    let params = params.sanitised();
    let x = finite_or_zero(x);
    let wet = clipper_shape(params, x);
    ((1.0 - params.mix) * x + params.mix * wet) * db_to_gain(params.trim_db)
}

/// 过采样下采样后的零延迟吉布斯过冲包络守卫状态（瞬时起音 + 1.5 ms 保持 + 30 ms 平滑释放）。
#[derive(Clone, Copy, Debug)]
struct PostCeilingGuard {
    env: f32,
    hold_rem: u32,
    hold_samples: u32,
    rel_coeff: f32,
}

impl PostCeilingGuard {
    const fn new() -> Self {
        Self {
            env: 0.0,
            hold_rem: 0,
            hold_samples: 72, // 1.5 ms @ 48 kHz
            rel_coeff: 0.9993,
        }
    }

    fn configure(&mut self, sample_rate: f32) {
        let sr = crate::math::sanitise_sample_rate(sample_rate);
        self.hold_samples = ((0.0015 * sr) as u32).clamp(16, 512);
        self.rel_coeff = libm::expf(-1.0 / (0.030 * sr).max(1.0));
        self.reset();
    }

    fn reset(&mut self) {
        self.env = 0.0;
        self.hold_rem = 0;
    }

    #[inline]
    fn process_slice(&mut self, data: &mut [f32], limit: f32) {
        if limit <= 0.0 {
            data.fill(0.0);
            self.reset();
            return;
        }
        let mut env = self.env;
        let mut hold = self.hold_rem;
        let hold_samples = self.hold_samples;
        let rel = self.rel_coeff;
        for sample in data.iter_mut() {
            let x = *sample;
            let ax = x.abs();
            let decayed = if hold > 0 {
                hold -= 1;
                env
            } else {
                crate::math::flush_denormal(env * rel)
            };
            if ax >= decayed {
                env = ax;
                hold = hold_samples;
            } else {
                env = decayed;
            }
            if env > limit {
                *sample = x * (limit / env);
            }
        }
        self.env = env;
        self.hold_rem = hold;
    }
}

/// 软削波器（立体声；每声道一组过采样级联状态）。
pub struct Clipper {
    params: ClipperParams,
    curve: ClipperCurve,
    stage_count: usize,
    stages_l: [Oversampler2x; 3],
    stages_r: [Oversampler2x; 3],
    guard_l: PostCeilingGuard,
    guard_r: PostCeilingGuard,
    buf_a: Vec<f32>,
    buf_b: Vec<f32>,
    scratch: Vec<f32>,
    sample_rate: f32,
    mix_smooth: [ParamSmoother; 2],
    trim_smooth: [ParamSmoother; 2],
    params_primed: bool,
    ready: bool,
}

impl Default for Clipper {
    fn default() -> Self {
        Self::new()
    }
}

impl Clipper {
    /// 构造一个**未配置**的实例（直通）。
    #[must_use]
    pub fn new() -> Self {
        let params = ClipperParams::DEFAULT.sanitised();
        Self {
            params,
            curve: ClipperCurve::from_sanitised(params),
            stage_count: params.oversample_stages(),
            stages_l: [Oversampler2x::new(); 3],
            stages_r: [Oversampler2x::new(); 3],
            guard_l: PostCeilingGuard::new(),
            guard_r: PostCeilingGuard::new(),
            buf_a: Vec::new(),
            buf_b: Vec::new(),
            scratch: Vec::new(),
            sample_rate: crate::DEFAULT_SAMPLE_RATE_F32,
            mix_smooth: [
                ParamSmoother::const_with_value(params.mix),
                ParamSmoother::const_with_value(params.mix),
            ],
            trim_smooth: [
                ParamSmoother::const_with_value(db_to_gain(params.trim_db)),
                ParamSmoother::const_with_value(db_to_gain(params.trim_db)),
            ],
            params_primed: false,
            ready: false,
        }
    }

    /// 配置（分配缓冲并清状态）。**只能在音频回调之外调用** [ARCH-RT-001]。
    pub fn configure(&mut self, sample_rate: f32) {
        let max_len = 8 * CLIPPER_CHUNK_FRAMES;
        self.buf_a = vec![0.0; max_len];
        self.buf_b = vec![0.0; max_len];
        self.scratch = vec![0.0; 16_384];
        self.sample_rate = crate::math::sanitise_sample_rate(sample_rate);
        let os_sr = self.sample_rate * (1usize << self.stage_count) as f32;
        for ch in 0..2 {
            self.mix_smooth[ch].set_sample_rate(os_sr);
            self.mix_smooth[ch].snap_to(self.curve.mix);
            self.trim_smooth[ch].set_sample_rate(os_sr);
            self.trim_smooth[ch].snap_to(self.curve.trim_gain);
        }
        self.params_primed = false;
        self.guard_l.configure(sample_rate);
        self.guard_r.configure(sample_rate);
        self.reset();
        self.ready = true;
    }

    /// 是否已配置。
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.ready
    }

    /// 写参数（`sanitised()` 后存入；未变化时直接返回）。
    pub fn set_params(&mut self, params: ClipperParams) {
        let sanitised = params.sanitised();
        if sanitised == self.params {
            return;
        }
        self.params = sanitised;
        self.curve = ClipperCurve::from_sanitised(sanitised);
        let prev_stages = self.stage_count;
        self.stage_count = sanitised.oversample_stages();
        if self.stage_count != prev_stages {
            let os_sr = self.sample_rate * (1usize << self.stage_count) as f32;
            for ch in 0..2 {
                self.mix_smooth[ch].set_sample_rate(os_sr);
                self.trim_smooth[ch].set_sample_rate(os_sr);
            }
        }
        if !self.params_primed {
            for ch in 0..2 {
                self.mix_smooth[ch].snap_to(self.curve.mix);
                self.trim_smooth[ch].snap_to(self.curve.trim_gain);
            }
        } else {
            for ch in 0..2 {
                self.mix_smooth[ch].set_target(self.curve.mix);
                self.trim_smooth[ch].set_target(self.curve.trim_gain);
            }
        }
    }

    /// 当前参数（已 `sanitised`）。
    #[must_use]
    pub const fn params(&self) -> ClipperParams {
        self.params
    }

    /// 本级是否执行：`mix > 0`（读已 sanitised 的值）。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.params.mix > 0.0
            || !self.mix_smooth[0].is_settled()
            || !self.trim_smooth[0].is_settled()
    }

    /// 当前配置引入的过采样延迟（帧）[P1-10]。
    #[must_use]
    pub fn latency_samples(&self) -> usize {
        self.params.latency_frames() as usize
    }

    /// 清空全部时间状态（过采样历史），不碰参数。
    pub fn reset(&mut self) {
        for stage in self.stages_l.iter_mut().chain(self.stages_r.iter_mut()) {
            stage.reset();
        }
        self.guard_l.reset();
        self.guard_r.reset();
    }

    /// 原地处理一个立体声块（取两声道较短者）。未配置时直通。
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if !self.ready {
            return;
        }
        self.params_primed = true;
        let frames = left.len().min(right.len());
        let mut offset = 0;
        while offset < frames {
            let n = (frames - offset).min(CLIPPER_CHUNK_FRAMES);
            let (l, r) = (
                &mut left[offset..offset + n],
                &mut right[offset..offset + n],
            );
            let Self {
                stages_l,
                stages_r,
                guard_l,
                guard_r,
                buf_a,
                buf_b,
                scratch,
                curve,
                stage_count,
                mix_smooth,
                trim_smooth,
                ..
            } = &mut *self;
            let [mix_l, mix_r] = mix_smooth;
            let [trim_l, trim_r] = trim_smooth;
            process_channel(
                *curve,
                *stage_count,
                stages_l,
                guard_l,
                buf_a,
                buf_b,
                scratch,
                mix_l,
                trim_l,
                l,
            );
            process_channel(
                *curve,
                *stage_count,
                stages_r,
                guard_r,
                buf_a,
                buf_b,
                scratch,
                mix_r,
                trim_r,
                r,
            );
            offset += n;
        }
    }

    /// 处理单声道（实时插入链的单声道路径用左声道状态组）。
    pub fn process_mono(&mut self, mono: &mut [f32]) {
        if !self.ready {
            return;
        }
        self.params_primed = true;
        let mut offset = 0;
        while offset < mono.len() {
            let n = (mono.len() - offset).min(CLIPPER_CHUNK_FRAMES);
            let slice = &mut mono[offset..offset + n];
            let Self {
                stages_l,
                guard_l,
                buf_a,
                buf_b,
                scratch,
                curve,
                stage_count,
                mix_smooth,
                trim_smooth,
                ..
            } = &mut *self;
            process_channel(
                *curve,
                *stage_count,
                stages_l,
                guard_l,
                buf_a,
                buf_b,
                scratch,
                &mut mix_smooth[0],
                &mut trim_smooth[0],
                slice,
            );
            offset += n;
        }
    }
}

/// 块级预计算的削波曲线常数（把 3 次 `db_to_gain` 与 2 次 `sanitised` 提出逐样本循环）。
#[derive(Clone, Copy)]
struct ClipperCurve {
    drive_gain: f32,
    ceiling: f32,
    knee_start: f32,
    knee_db: f32,
    width: f32,
    mix: f32,
    dry: f32,
    trim_gain: f32,
    curve_mode: u8,
}

impl ClipperCurve {
    #[inline]
    fn from_sanitised(params: ClipperParams) -> Self {
        let drive_gain = db_to_gain(params.drive_db);
        let ceiling = db_to_gain(params.ceiling_db);
        let knee_start = ceiling * db_to_gain(-params.knee_db);
        let width = ceiling - knee_start;
        Self {
            drive_gain,
            ceiling,
            knee_start,
            knee_db: params.knee_db,
            width,
            mix: params.mix,
            dry: 1.0 - params.mix,
            trim_gain: db_to_gain(params.trim_db),
            curve_mode: if params.curve >= 1.5 {
                2
            } else if params.curve >= 0.5 {
                1
            } else {
                0
            },
        }
    }

    #[inline]
    fn shape_slice(
        self,
        samples: &mut [f32],
        mix_smooth: &mut ParamSmoother,
        trim_smooth: &mut ParamSmoother,
    ) {
        if mix_smooth.is_settled() && trim_smooth.is_settled() {
            self.shape_slice_raw(samples);
            if self.trim_gain != 1.0 {
                for slot in samples.iter_mut() {
                    *slot *= self.trim_gain;
                }
            }
            return;
        }
        let drive_gain = self.drive_gain;
        let ceiling = self.ceiling;
        let knee_start = self.knee_start;
        let width = self.width;
        let inv_ceiling = 1.0 / ceiling;
        let inv_width = if width > 0.0 { 1.0 / width } else { 0.0 };
        for slot in samples.iter_mut() {
            let x = finite_or_zero(*slot);
            let wet = if self.curve_mode == 1 {
                ceiling * crate::math::fast_tanh_pade76(x * drive_gain * inv_ceiling)
            } else {
                let v = x * drive_gain;
                let a = v.abs();
                if a <= 0.0 {
                    0.0
                } else if a <= knee_start {
                    v
                } else if self.knee_db <= 0.0 {
                    ceiling.copysign(v)
                } else if self.curve_mode == 2 {
                    let shaped = knee_start
                        + width * crate::math::fast_tanh_pade76((a - knee_start) * inv_width);
                    shaped.copysign(v)
                } else {
                    let shaped =
                        knee_start + width * (1.0 - libm::expf(-(a - knee_start) * inv_width));
                    shaped.copysign(v)
                }
            };
            let m = mix_smooth.process();
            let t = trim_smooth.process();
            *slot = ((1.0 - m) * x + m * wet) * t;
        }
    }

    #[inline]
    fn shape_slice_raw(self, samples: &mut [f32]) {
        let drive_gain = self.drive_gain;
        let ceiling = self.ceiling;
        let knee_start = self.knee_start;
        let width = self.width;
        let mix = self.mix;
        let dry = self.dry;
        if self.curve_mode == 1 {
            let inv_ceiling = 1.0 / ceiling;
            for slot in samples.iter_mut() {
                let x = finite_or_zero(*slot);
                let wet = ceiling * crate::math::fast_tanh_pade76(x * drive_gain * inv_ceiling);
                *slot = dry * x + mix * wet;
            }
            return;
        }
        if self.curve_mode == 2 {
            if self.knee_db <= 0.0 {
                for slot in samples.iter_mut() {
                    let x = finite_or_zero(*slot);
                    let v = x * drive_gain;
                    let a = v.abs();
                    let wet = if a <= knee_start {
                        v
                    } else {
                        ceiling.copysign(v)
                    };
                    *slot = dry * x + mix * wet;
                }
            } else {
                let inv_width = 1.0 / width;
                for slot in samples.iter_mut() {
                    let x = finite_or_zero(*slot);
                    let v = x * drive_gain;
                    let a = v.abs();
                    let wet = if a <= 0.0 {
                        0.0
                    } else if a <= knee_start {
                        v
                    } else {
                        let shaped = knee_start
                            + width * crate::math::fast_tanh_pade76((a - knee_start) * inv_width);
                        shaped.copysign(v)
                    };
                    *slot = dry * x + mix * wet;
                }
            }
            return;
        }
        if self.knee_db <= 0.0 {
            if mix == 1.0 && dry == 0.0 {
                for slot in samples.iter_mut() {
                    let x = finite_or_zero(*slot);
                    let v = x * drive_gain;
                    let a = v.abs();
                    let wet = if a <= 0.0 {
                        0.0
                    } else if a <= knee_start {
                        v
                    } else {
                        ceiling.copysign(v)
                    };
                    *slot = dry * x + wet;
                }
            } else {
                for slot in samples.iter_mut() {
                    let x = finite_or_zero(*slot);
                    let v = x * drive_gain;
                    let a = v.abs();
                    let wet = if a <= 0.0 {
                        0.0
                    } else if a <= knee_start {
                        v
                    } else {
                        ceiling.copysign(v)
                    };
                    *slot = dry * x + mix * wet;
                }
            }
        } else if mix == 1.0 && dry == 0.0 {
            let neg_inv_width = -1.0 / width;
            for slot in samples.iter_mut() {
                let x = finite_or_zero(*slot);
                let v = x * drive_gain;
                let a = v.abs();
                let wet = if a <= 0.0 {
                    0.0
                } else if a <= knee_start {
                    v
                } else {
                    let shaped =
                        knee_start + width * (1.0 - libm::expf((a - knee_start) * neg_inv_width));
                    shaped.copysign(v)
                };
                *slot = wet;
            }
        } else {
            let neg_inv_width = -1.0 / width;
            for slot in samples.iter_mut() {
                let x = finite_or_zero(*slot);
                let v = x * drive_gain;
                let a = v.abs();
                let wet = if a <= 0.0 {
                    0.0
                } else if a <= knee_start {
                    v
                } else {
                    let shaped =
                        knee_start + width * (1.0 - libm::expf((a - knee_start) * neg_inv_width));
                    shaped.copysign(v)
                };
                *slot = dry * x + mix * wet;
            }
        }
    }
}

/// 单声道一小块：过采样往返 + 高率域曲线/干湿。
#[allow(clippy::too_many_arguments)]
fn process_channel(
    curve: ClipperCurve,
    stage_count: usize,
    stages: &mut [Oversampler2x; 3],
    guard: &mut PostCeilingGuard,
    buf_a: &mut [f32],
    buf_b: &mut [f32],
    scratch: &mut [f32],
    mix_smooth: &mut ParamSmoother,
    trim_smooth: &mut ParamSmoother,
    data: &mut [f32],
) {
    if data.iter().all(|&s| s.to_bits() == 0)
        && stages
            .iter()
            .take(stage_count)
            .all(Oversampler2x::is_silent)
    {
        mix_smooth.snap_to(mix_smooth.target());
        trim_smooth.snap_to(trim_smooth.target());
        return;
    }
    if stage_count == 0 {
        curve.shape_slice(data, mix_smooth, trim_smooth);
        if curve.mix >= 1.0 {
            let limit = curve.ceiling * curve.trim_gain.abs();
            for sample in data.iter_mut() {
                *sample = sample.clamp(-limit, limit);
            }
        }
        return;
    }
    let n = data.len();
    let mut src: &mut [f32] = buf_a;
    let mut dst: &mut [f32] = buf_b;
    stages[0].upsample(data, &mut src[..n * 2], scratch);
    let mut cur = n * 2;
    for stage in stages.iter_mut().take(stage_count).skip(1) {
        stage.upsample(&src[..cur], &mut dst[..cur * 2], scratch);
        core::mem::swap(&mut src, &mut dst);
        cur *= 2;
    }
    curve.shape_slice(&mut src[..cur], mix_smooth, trim_smooth);
    for stage in stages.iter_mut().take(stage_count).skip(1).rev() {
        stage.downsample(&src[..cur], &mut dst[..cur / 2], scratch);
        core::mem::swap(&mut src, &mut dst);
        cur /= 2;
    }
    debug_assert_eq!(cur, n * 2);
    stages[0].downsample(&src[..cur], data, scratch);
    if curve.mix >= 1.0 {
        // 过采样抽取滤波器的吉布斯振铃会让峰值略越过 ceiling；
        // 用零延迟峰值包络守卫（瞬时起音 + 1.5 ms 保持 + 30 ms 释放）平滑缩放而非 1× 硬削波，
        // 既严格保证 |y| <= ceiling×trim，又避免在基带重新引入 1× 混叠镜像。
        let limit = curve.ceiling * curve.trim_gain.abs();
        guard.process_slice(data, limit);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::assert_close;

    #[test]
    fn shape_mixed_matches_default_curve() {
        // Explicit +6 dB drive curve: ceiling -1 dB, knee 3 dB, mix 1.
        // Expected values computed independently in f64 (see PREMISE.md).
        let p = ClipperParams {
            drive_db: 6.0,
            ..ClipperParams::DEFAULT
        };
        let cases: &[(f32, f32)] = &[
            (0.0, 0.0),
            (0.05, 0.0997631),
            (0.1, 0.1995262),
            (-0.1, -0.1995262),
            (0.25, 0.4988156),
            (0.5, 0.8276189),
            (-0.5, -0.8276189),
            (1.0, 0.8898733),
            (-1.0, -0.8898733),
            (2.0, 0.8912503),
        ];
        for &(x, expected) in cases {
            assert_close(clipper_shape_mixed(p, x), expected, 1e-5);
        }
    }

    #[test]
    fn shape_mixed_hard_knee_and_dry() {
        let hard = ClipperParams {
            drive_db: 0.0,
            ceiling_db: -1.0,
            knee_db: 0.0,
            mix: 1.0,
            oversample: 1.0,
            ..ClipperParams::DEFAULT
        };
        assert_close(clipper_shape_mixed(hard, 0.5), 0.5, 1e-6);
        assert_close(clipper_shape_mixed(hard, 1.0), 0.8912509, 1e-6);
        assert_close(clipper_shape_mixed(hard, -1.5), -0.8912509, 1e-6);
        // mix == 0 is the identity: output equals input exactly.
        let dry = ClipperParams {
            mix: 0.0,
            ..ClipperParams::DEFAULT
        };
        assert_eq!(clipper_shape_mixed(dry, 0.5), 0.5);
        assert_eq!(clipper_shape_mixed(dry, -1.0), -1.0);
        // Non-finite input is silenced.
        assert_eq!(clipper_shape_mixed(ClipperParams::DEFAULT, f32::NAN), 0.0);
    }

    #[test]
    fn process_mono_oversample_1_matches_shape_mixed_bit_exact() {
        // Pins the ed7e091b2 ClipperCurve path: with oversample == 1 the
        // block process must be bit-identical to the free function.
        let params = ClipperParams {
            oversample: 1.0,
            ..ClipperParams::DEFAULT
        };
        let mut clipper = Clipper::new();
        clipper.configure(48_000.0);
        clipper.set_params(params);
        let input: Vec<f32> = (-40..=40).map(|i| i as f32 * 0.05).collect();
        let mut mono = input.clone();
        clipper.process_mono(&mut mono);
        for (i, (&got, &x)) in mono.iter().zip(&input).enumerate() {
            let expected = clipper_shape_mixed(params, x);
            assert_eq!(got, expected, "sample {i} (x={x}) differs");
        }
    }

    #[test]
    fn process_mono_clips_at_ceiling() {
        let mut clipper = Clipper::new();
        clipper.configure(48_000.0);
        clipper.set_params(ClipperParams {
            oversample: 1.0,
            ..ClipperParams::DEFAULT
        });
        let mut mono = vec![10.0; 8];
        clipper.process_mono(&mut mono);
        for &s in &mono {
            assert_close(s, 0.8912509, 1e-5);
        }
    }
}

#[cfg(test)]
mod trim_tests {
    use super::*;

    /// `ISS-MY0PQGDH`：clipper_trim_db 必须在干湿混合后真实缩放输出，且与 drive 独立。
    #[test]
    fn clipper_trim_db_applies_post_mix_makeup_gain() {
        let flat = ClipperParams {
            drive_db: 0.0,
            ceiling_db: 0.0,
            knee_db: 0.0,
            mix: 1.0,
            oversample: 1.0,
            curve: ClipperParams::CURVE_TANH_KNEE,
            trim_db: 0.0,
        };
        let boosted = ClipperParams {
            trim_db: 6.0,
            ..flat
        };
        let base = clipper_shape_mixed(flat, 0.05);
        let louder = clipper_shape_mixed(boosted, 0.05);
        assert!(
            (louder / base - 1.995_262_3).abs() < 1e-3,
            "base={base} louder={louder}"
        );
        let clamped = ClipperParams {
            trim_db: 100.0,
            ..flat
        };
        assert_eq!(clamped.sanitised().trim_db, 24.0);
    }
    #[test]
    fn oversampled_wet_output_never_exceeds_ceiling_times_trim() {
        let mut params = ClipperParams::DEFAULT;
        params.drive_db = 18.0;
        params.knee_db = 0.0;
        params.mix = 1.0;
        params.trim_db = 0.0;
        let limit = 10f32.powf(params.ceiling_db / 20.0);
        for stages in [1u32, 2, 3] {
            params.oversample = match stages {
                1 => 1.0,
                2 => 2.0,
                _ => 8.0,
            };
            let mut c = Clipper::new();
            c.configure(48_000.0);
            c.set_params(params);
            let mut buf: Vec<f32> = (0..2048).map(|i| (i as f32 * 0.37).sin() * 1.7).collect();
            c.process_mono(&mut buf);
            let peak = buf.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(
                peak <= limit + 1e-5,
                "stage={stages} peak={peak} limit={limit}"
            );
        }
    }
    #[test]
    fn default_clipper_does_not_add_implicit_drive_when_only_ceiling_is_set() {
        let mut params = ClipperParams::DEFAULT;
        params.ceiling_db = -3.0;
        let mut c = Clipper::new();
        c.configure(48_000.0);
        c.set_params(params);
        let mut buf = vec![0.1f32; 256];
        c.process_mono(&mut buf);
        // 0.1 远低于 -3 dBFS 膝点，若默认带 +6 dB 驱动会被放大到约 0.2。
        assert!(
            (buf[128] - 0.1).abs() < 1e-3,
            "unexpected gain: {}",
            buf[128]
        );
    }

    #[test]
    fn oversampled_4x_clipper_suppresses_9khz_aliasing_without_exceeding_ceiling() {
        let sr = 48_000.0_f32;
        let n = 16_384usize;
        let sine9k: Vec<f32> = (0..n)
            .map(|i| 0.5 * libm::sinf(core::f32::consts::TAU * 9_000.0 * i as f32 / sr))
            .collect();
        let dft_mag = |s: &[f32], freq: f32| -> f32 {
            let mut re = 0.0_f64;
            let mut im = 0.0_f64;
            let mut wsum = 0.0_f64;
            let w = core::f64::consts::TAU * f64::from(freq) / f64::from(sr);
            for (i, &x) in s.iter().enumerate() {
                let win = 0.5 - 0.5 * (core::f64::consts::TAU * i as f64 / s.len() as f64).cos();
                let a = w * i as f64;
                re += f64::from(x) * win * a.cos();
                im -= f64::from(x) * win * a.sin();
                wsum += win;
            }
            (2.0 * (re * re + im * im).sqrt() / wsum) as f32
        };
        let run = |os: f32| {
            let mut c = Clipper::new();
            c.configure(sr);
            c.set_params(ClipperParams {
                drive_db: 12.0,
                ceiling_db: -1.0,
                knee_db: 2.0,
                mix: 1.0,
                oversample: os,
                curve: ClipperParams::CURVE_TANH_KNEE,
                trim_db: 0.0,
            });
            let mut buf = sine9k.clone();
            c.process_mono(&mut buf);
            let mid = &buf[n / 4..3 * n / 4];
            let peak = mid.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
            let fund = dft_mag(mid, 9_000.0);
            let a3k = dft_mag(mid, 3_000.0);
            let a21k = dft_mag(mid, 21_000.0);
            (peak, a3k / fund.max(1e-9), a21k / fund.max(1e-9))
        };
        let limit = 10f32.powf(-1.0 / 20.0);
        let (_, a3k_1x, a21k_1x) = run(1.0);
        let (peak_4x, a3k_4x, a21k_4x) = run(4.0);
        assert!(peak_4x <= limit + 1e-5, "4x peak={peak_4x} > limit={limit}");
        // 4x 过采样必须比 1x 至少多抑制 35 dB（幅度比 < 1/56）的 3 kHz / 21 kHz 折叠混叠
        assert!(
            a3k_4x < a3k_1x * 0.015 && a3k_4x < 1.0e-3,
            "4x 3kHz alias not suppressed: 1x={a3k_1x:.5}, 4x={a3k_4x:.6}"
        );
        assert!(
            a21k_4x < a21k_1x * 0.015 && a21k_4x < 1.0e-3,
            "4x 21kHz alias not suppressed: 1x={a21k_1x:.5}, 4x={a21k_4x:.6}"
        );
    }

    #[test]
    fn live_mix_and_trim_step_automation_is_smoothed_without_click() {
        let mut clipper = Clipper::new();
        clipper.configure(48_000.0);
        let mut p = ClipperParams {
            drive_db: 12.0,
            ceiling_db: -3.0,
            mix: 0.0,
            trim_db: 0.0,
            oversample: 0.0,
            ..ClipperParams::DEFAULT
        };
        clipper.set_params(p);
        let mut l = vec![0.4f32; 256];
        let mut r = vec![0.4f32; 256];
        clipper.process(&mut l, &mut r);
        let last_before = l[255];

        p.mix = 1.0;
        p.trim_db = 6.0;
        clipper.set_params(p);
        let mut l2 = vec![0.4f32; 256];
        let mut r2 = vec![0.4f32; 256];
        clipper.process(&mut l2, &mut r2);
        let step_delta = (l2[0] - last_before).abs();
        assert!(
            step_delta < 0.05,
            "clipper live mix/trim step should ramp smoothly, got boundary delta {step_delta}"
        );
    }
}
