//! 前馈式压缩器：软膝静态曲线 + 电平域起振/释放弹道。[ARCH-RT-001] [ARCH-DET-001]

use crate::math::{db_to_gain, finite_or_zero, sanitise_sample_rate};

/// 电平下限（dBFS）。低于此值的输入按静音处理。
pub const MIN_LEVEL_DB: f32 = -120.0;

/// 检波器均方的下限（线性功率，无量纲）。
pub const POWER_FLOOR: f32 = 1.0e-12;

/// 阈值合法域的上界（dBFS）。
pub const MAX_THRESHOLD_DB: f32 = 24.0;

/// 比率上界。`1000:1` 之上与 `∞:1`（限制器）在 `f32` 上已无实际差别。
pub const MAX_RATIO: f32 = 1_000.0;

/// 拐点（软膝）宽度上界（dB）。`24 dB` 已覆盖"能听见拐点"的全部用法。
pub const MAX_KNEE_DB: f32 = 24.0;

/// 起振/释放时间常数的下界（秒）。`0.1 ms` 在 48 kHz 下是 4.8 个样本，
pub const MIN_TIME_S: f32 = 0.000_1;

/// 起振/释放时间常数的上界（秒）。
pub const MAX_TIME_S: f32 = 10.0;

/// makeup（补偿增益）的合法域（dB）。负值合法（允许用压缩器做衰减）。
pub const MAX_MAKEUP_DB: f32 = 24.0;

/// 检波器平均窗口时间常数的默认值（秒）。
pub const DEFAULT_DETECTOR_S: f32 = 0.005;

/// 侧链高通滤波器截止频率下界（Hz）。`0.0` 表示关闭（旁路）。
pub const MIN_SIDECHAIN_HPF_HZ: f32 = 20.0;

/// 侧链高通滤波器截止频率上界（Hz）。覆盖总线/鼓组/母带去低频抽吸的常用频段。
pub const MAX_SIDECHAIN_HPF_HZ: f32 = 300.0;

/// 压缩器前瞻缓冲时长上界（毫秒）。
pub const MAX_LOOKAHEAD_MS: f32 = 5.0;

/// 固定前瞻循环缓冲长度（2 的幂，48 kHz 下 240 帧 = 5.0 ms 精确无截断，零堆分配）。
const MAX_LOOKAHEAD_FRAMES: usize = 256;
const LOOKAHEAD_MASK: usize = MAX_LOOKAHEAD_FRAMES - 1;

#[inline]
#[must_use]
fn lookahead_frames_for(lookahead_ms: f32, sample_rate: f32) -> usize {
    if !lookahead_ms.is_finite() || lookahead_ms <= 0.0 {
        return 0;
    }
    let ms = lookahead_ms.clamp(0.0, MAX_LOOKAHEAD_MS);
    let sr = sanitise_sample_rate(sample_rate);
    (libm::roundf(ms * 0.001 * sr).max(0.0) as usize).min(MAX_LOOKAHEAD_FRAMES - 1)
}

/// 压缩器参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompressorParams {
    /// 阈值（dBFS）。电平低于它 ⇒ 增益 0 dB。
    pub threshold_db: f32,
    /// 比率 `R ≥ 1`（`4.0` = 4:1）。`1.0` ⇒ 完全透明（`gain_db` 恒为 0）。
    pub ratio: f32,
    /// 软膝宽度（dB）。`0.0` ⇒ 硬膝（在阈值处一个折角）。
    pub knee_db: f32,
    /// 检波器平均窗口的时间常数 `τ`（秒）。**对称**平均，见模块注释 §3.2 / §3.4。
    pub detector_s: f32,
    /// 起振时间常数 `τ`（秒）。见模块注释 §3 / §3.3。
    pub attack_s: f32,
    /// 释放时间常数 `τ`（秒）。见模块注释 §3。
    pub release_s: f32,
    /// makeup 补偿增益（dB），在压缩增益**之后**相乘（顺序见模块注释 §5 与 §1）。
    pub makeup_db: f32,
    /// 并行压缩干湿混合比（`0..=1`，`1.0` = 全湿）。默认 `1.0`。
    pub mix: f32,
    /// 侧链检波路径一阶高通截止频率（Hz）。`0.0` = 关闭（默认）；`> 0` 钳制到 `20..=300 Hz`，
    /// 仅过滤检波路径以消除底鼓/超低频引发的总线抽吸（pumping），不影响主音频路径。
    pub sidechain_hpf_hz: f32,
    /// 增益保持时长（秒，`0.0..=1.0`，默认 `0.0`）：在进入释放前保持当前压降电平 [P1-7]。
    pub hold_s: f32,
    /// 自动补偿增益开关（默认 `false`）：开启时按阈值与比率叠加静态补偿增益 [P1-7]。
    pub auto_makeup: bool,
    /// 零分配前瞻缓冲时长（毫秒，`0.0..=5.0`，默认 `0.0`）。
    pub lookahead_ms: f32,
}

impl CompressorParams {
    /// 默认参数：阈值 −12 dBFS、比率 4:1、软膝 6 dB、检波 5 ms、起振 10 ms、
    pub const DEFAULT: Self = Self {
        threshold_db: -12.0,
        ratio: 4.0,
        knee_db: 6.0,
        detector_s: DEFAULT_DETECTOR_S,
        attack_s: 0.010,
        release_s: 0.100,
        makeup_db: 0.0,
        mix: 1.0,
        sidechain_hpf_hz: 0.0,
        hold_s: 0.0,
        auto_makeup: false,
        lookahead_ms: 0.0,
    };

    /// 返回把每个字段钳到合法域后的副本。**全定义**：任何输入（含 `NaN`/`∞`）都有返回值。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            threshold_db: clamp_low(self.threshold_db, MIN_LEVEL_DB, MAX_THRESHOLD_DB),
            ratio: clamp_low(self.ratio, 1.0, MAX_RATIO),
            knee_db: clamp_low(self.knee_db, 0.0, MAX_KNEE_DB),
            detector_s: clamp_low(self.detector_s, MIN_TIME_S, MAX_TIME_S),
            attack_s: clamp_low(self.attack_s, MIN_TIME_S, MAX_TIME_S),
            release_s: clamp_low(self.release_s, MIN_TIME_S, MAX_TIME_S),
            makeup_db: clamp_low(self.makeup_db, -MAX_MAKEUP_DB, MAX_MAKEUP_DB),
            mix: if self.mix.is_finite() {
                self.mix.clamp(0.0, 1.0)
            } else {
                1.0
            },
            sidechain_hpf_hz: if self.sidechain_hpf_hz.is_finite() && self.sidechain_hpf_hz > 0.0 {
                self.sidechain_hpf_hz
                    .clamp(MIN_SIDECHAIN_HPF_HZ, MAX_SIDECHAIN_HPF_HZ)
            } else {
                0.0
            },
            hold_s: if self.hold_s.is_finite() && self.hold_s > 0.0 {
                self.hold_s.clamp(0.0, 1.0)
            } else {
                0.0
            },
            auto_makeup: self.auto_makeup,
            lookahead_ms: if self.lookahead_ms.is_finite() && self.lookahead_ms > 0.0 {
                self.lookahead_ms.clamp(0.0, MAX_LOOKAHEAD_MS)
            } else {
                0.0
            },
        }
    }

    /// 有效 makeup 增益（dB）：含 `auto_makeup` 静态补偿（`auto_makeup == false` 时恒等于 `makeup_db`）。
    #[must_use]
    pub fn effective_makeup_db(self) -> f32 {
        let p = self.sanitised();
        if p.auto_makeup && p.ratio > 1.0 {
            let auto_db = (-p.threshold_db * (1.0 - 1.0 / p.ratio) * 0.5).clamp(0.0, 24.0);
            (p.makeup_db + auto_db).clamp(-MAX_MAKEUP_DB, MAX_MAKEUP_DB)
        } else {
            p.makeup_db
        }
    }
}

impl Default for CompressorParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 静态曲线：给定**输入电平**（dBFS）与参数，返回**输出电平**（dBFS）。纯函数。
#[must_use]
pub fn output_db_for(level_db: f32, params: CompressorParams) -> f32 {
    let p = params.sanitised();
    if !level_db.is_finite() {
        return MIN_LEVEL_DB;
    }
    let level_db = level_db.max(MIN_LEVEL_DB);
    let over = level_db - p.threshold_db;
    if p.knee_db <= 0.0 {
        return if over <= 0.0 {
            level_db
        } else {
            p.threshold_db + over / p.ratio
        };
    }
    let half = p.knee_db * 0.5;
    if over <= -half {
        level_db
    } else if over < half {
        let shifted = over + half;
        level_db + (1.0 / p.ratio - 1.0) * shifted * shifted / (2.0 * p.knee_db)
    } else {
        p.threshold_db + over / p.ratio
    }
}

/// 静态曲线：给定**输入电平**（dBFS）与参数，返回**增益**（dB，负值 = 衰减）。纯函数。
#[must_use]
pub fn gain_db_for(level_db: f32, params: CompressorParams) -> f32 {
    let p = params.sanitised();
    if !level_db.is_finite() {
        return 0.0;
    }
    let level_db = level_db.max(MIN_LEVEL_DB);
    let over = level_db - p.threshold_db;
    if p.knee_db <= 0.0 {
        return if over <= 0.0 {
            0.0
        } else {
            over / p.ratio - over
        };
    }
    let half = p.knee_db * 0.5;
    if over <= -half {
        0.0
    } else if over < half {
        let shifted = over + half;
        (1.0 / p.ratio - 1.0) * shifted * shifted / (2.0 * p.knee_db)
    } else {
        over / p.ratio - over
    }
}

/// 一阶低通的 `α`：`α = 1 − exp(−1/(τ·fs))`。
#[must_use]
fn one_pole_alpha(time_s: f32, sample_rate: f32) -> f32 {
    let sample_rate = sanitise_sample_rate(sample_rate);
    let time_s = if time_s.is_finite() {
        time_s.clamp(MIN_TIME_S, MAX_TIME_S)
    } else {
        MIN_TIME_S
    };
    1.0 - libm::expf(-1.0 / (time_s * sample_rate))
}

/// 侧链一阶高通系数 `R = exp(-2π·fc/fs)`；`hz <= 0` 返回 `0.0`（旁路）。
#[must_use]
fn sidechain_hpf_coeff(hz: f32, sample_rate: f32) -> f32 {
    if !hz.is_finite() || hz <= 0.0 {
        return 0.0;
    }
    let sample_rate = sanitise_sample_rate(sample_rate);
    let fc = hz.clamp(MIN_SIDECHAIN_HPF_HZ, MAX_SIDECHAIN_HPF_HZ);
    libm::expf(-core::f32::consts::TAU * fc / sample_rate)
}

/// 推进一阶高通：`y[n] = R · (y[n-1] + x[n] - x[n-1])`，带防非正规数钳底。
#[inline]
fn step_sc_hpf(x: f32, coeff: f32, x1: &mut f32, y1: &mut f32) -> f32 {
    let y = coeff * (*y1 + x - *x1);
    *x1 = x;
    let y = if y.is_finite() && y.abs() >= 1.0e-20 {
        y
    } else {
        0.0
    };
    *y1 = y;
    y
}

/// 把手里的样本归到有限值：`NaN` 与 `±∞` ⇒ `0.0`。
/// 计算**写回调用方缓冲**的那一个样本：`input · gain`，乘积非有限时归零。
#[inline]
#[must_use]
fn output_sample(input: f32, gain: f32) -> f32 {
    finite_or_zero(input * gain)
}

/// 钳到 `[low, high]`，且**非有限输入一律归到 `low`**。
#[inline]
#[must_use]
fn clamp_low(value: f32, low: f32, high: f32) -> f32 {
    if value.is_finite() {
        value.clamp(low, high)
    } else {
        low
    }
}

/// 前馈式立体声联动压缩器。全部状态是**标量**，`Copy`，无堆分配 [ARCH-RT-001]。
#[derive(Clone, Copy, Debug)]
pub struct Compressor {
    /// 钳到合法域的参数。逐样本路径从这里读阈值/比率/拐点/makeup（只读）。
    params: CompressorParams,
    sample_rate: f32,
    /// 检波器平均系数（对称，模块注释 §3.2）。
    alpha_detector: f32,
    /// 增益弹道系数（增益向更小走）。
    alpha_attack: f32,
    /// 增益弹道系数（增益向更大走）。
    alpha_release: f32,
    /// 侧链一阶高通系数（`0.0` = 旁路）。
    sc_hpf_coeff: f32,
    /// 侧链高通左声道上一输入/输出状态。
    sc_hpf_x1_l: f32,
    sc_hpf_y1_l: f32,
    /// 侧链高通右声道上一输入/输出状态。
    sc_hpf_x1_r: f32,
    sc_hpf_y1_r: f32,
    /// 光滑后的输入**均方**（线性功率，`≥` [`POWER_FLOOR`]）。弹道状态在这里。
    mean_square: f32,
    /// 下拐点以下的安全功率阈值（`10^((threshold - knee/2)/10) * 0.999`）。
    knee_low_power: f32,
    /// 预计算的静态曲线斜率 `1 / ratio - 1`（≤ 0），避免逐样本除法与 `sanitised()`。
    slope: f32,
    /// 预计算的半拐点宽度 `knee_db * 0.5`。
    half_knee: f32,
    /// 预计算的软膝二次项系数 `slope / (2 * knee_db)`（硬膝时为 0）。
    knee_quad_coeff: f32,
    /// 本帧的压缩增益（线性，`[0, 1]`）。**弹道状态在这一级**。
    gain_lin: f32,
    /// 全程出现过的**最小**线性增益（`≤ 1`）。`max_reduction_db` 由它派生：
    min_gain_lin: f32,
    /// makeup 的线性增益，由 `params.effective_makeup_db()` 派生（构造期算好）。
    makeup_gain: f32,
    /// 保持期目标样本数（由 `params.hold_s` 派生）。
    hold_samples: u32,
    /// 当前剩余保持样本数（进入释放前递减）。
    hold_samples_left: u32,
    /// 前瞻延迟线左/右声道（固定大小，零分配、`Copy`）。
    lookahead_l: [f32; MAX_LOOKAHEAD_FRAMES],
    lookahead_r: [f32; MAX_LOOKAHEAD_FRAMES],
    /// 当前前瞻帧数（`0` = 旁路直通）。
    lookahead_frames: usize,
    /// 循环缓冲写指针。
    lookahead_pos: usize,
    /// 全程出现过的最大增益衰减（dB，`≥ 0`）＝ `-gain_to_db(min_gain_lin)`。
    max_reduction_db: f32,
    /// 被压过的样本数（`gain_lin < 1` 的样本）。
    reductions: u64,
    /// 逐帧线性增益和（平均增益衰减读数用，T-FIX-2020453）。
    gain_lin_sum: f64,
    /// 计入 `gain_lin_sum` 的帧数（与 `processed` 的声道计数口径无关）。
    meter_frames: u64,
    /// 已处理样本数（按声道计）。
    processed: u64,
}

impl Compressor {
    /// 建一个压缩器。参数经 [`CompressorParams::sanitised`] 钳制。
    #[must_use]
    pub fn new(params: CompressorParams, sample_rate: f32) -> Self {
        let params = params.sanitised();
        let sample_rate = sanitise_sample_rate(sample_rate);
        let half_knee = params.knee_db * 0.5;
        let slope = 1.0 / params.ratio - 1.0;
        let knee_quad_coeff = if params.knee_db > 0.0 {
            slope / (2.0 * params.knee_db)
        } else {
            0.0
        };
        let knee_low_db = params.threshold_db - half_knee;
        let knee_low_power = libm::powf(10.0, knee_low_db / 10.0) * 0.999;
        Self {
            params,
            sample_rate,
            alpha_detector: one_pole_alpha(params.detector_s, sample_rate),
            alpha_attack: one_pole_alpha(params.attack_s, sample_rate),
            alpha_release: one_pole_alpha(params.release_s, sample_rate),
            sc_hpf_coeff: sidechain_hpf_coeff(params.sidechain_hpf_hz, sample_rate),
            sc_hpf_x1_l: 0.0,
            sc_hpf_y1_l: 0.0,
            sc_hpf_x1_r: 0.0,
            sc_hpf_y1_r: 0.0,
            mean_square: 0.0,
            knee_low_power,
            slope,
            half_knee,
            knee_quad_coeff,
            gain_lin: 1.0,
            min_gain_lin: 1.0,
            makeup_gain: db_to_gain(params.effective_makeup_db()),
            hold_samples: libm::roundf(params.hold_s * sample_rate).max(0.0) as u32,
            hold_samples_left: 0,
            lookahead_l: [0.0; MAX_LOOKAHEAD_FRAMES],
            lookahead_r: [0.0; MAX_LOOKAHEAD_FRAMES],
            lookahead_frames: lookahead_frames_for(params.lookahead_ms, sample_rate),
            lookahead_pos: 0,
            max_reduction_db: 0.0,
            reductions: 0,
            gain_lin_sum: 0.0,
            meter_frames: 0,
            processed: 0,
        }
    }

    /// 换参数。参数经 [`CompressorParams::sanitised`] 钳制；仅在对应字段变化时重算 `α`/`powf`。
    pub fn set_params(&mut self, params: CompressorParams) {
        let next = params.sanitised();
        if next == self.params {
            return;
        }
        let prev = self.params;
        self.params = next;
        if next.detector_s != prev.detector_s {
            self.alpha_detector = one_pole_alpha(next.detector_s, self.sample_rate);
        }
        if next.attack_s != prev.attack_s {
            self.alpha_attack = one_pole_alpha(next.attack_s, self.sample_rate);
        }
        if next.release_s != prev.release_s {
            self.alpha_release = one_pole_alpha(next.release_s, self.sample_rate);
        }
        if next.knee_db != prev.knee_db || next.ratio != prev.ratio {
            self.half_knee = next.knee_db * 0.5;
            self.slope = 1.0 / next.ratio - 1.0;
            self.knee_quad_coeff = if next.knee_db > 0.0 {
                self.slope / (2.0 * next.knee_db)
            } else {
                0.0
            };
        }
        if next.threshold_db != prev.threshold_db || next.knee_db != prev.knee_db {
            let knee_low_db = next.threshold_db - self.half_knee;
            self.knee_low_power = libm::powf(10.0, knee_low_db / 10.0) * 0.999;
        }
        if next.makeup_db != prev.makeup_db
            || next.auto_makeup != prev.auto_makeup
            || (next.auto_makeup
                && (next.threshold_db != prev.threshold_db || next.ratio != prev.ratio))
        {
            self.makeup_gain = db_to_gain(next.effective_makeup_db());
        }
        if next.hold_s != prev.hold_s {
            self.hold_samples = libm::roundf(next.hold_s * self.sample_rate).max(0.0) as u32;
            if self.hold_samples == 0 {
                self.hold_samples_left = 0;
            }
        }
        if next.lookahead_ms != prev.lookahead_ms {
            let next_frames = lookahead_frames_for(next.lookahead_ms, self.sample_rate);
            if next_frames != self.lookahead_frames {
                self.lookahead_frames = next_frames;
                if next_frames == 0 {
                    self.lookahead_l.fill(0.0);
                    self.lookahead_r.fill(0.0);
                    self.lookahead_pos = 0;
                }
            }
        }
        if next.sidechain_hpf_hz != prev.sidechain_hpf_hz {
            self.sc_hpf_coeff = sidechain_hpf_coeff(next.sidechain_hpf_hz, self.sample_rate);
            if next.sidechain_hpf_hz == 0.0 || prev.sidechain_hpf_hz == 0.0 {
                self.sc_hpf_x1_l = 0.0;
                self.sc_hpf_y1_l = 0.0;
                self.sc_hpf_x1_r = 0.0;
                self.sc_hpf_y1_r = 0.0;
            }
        }
    }

    /// 换采样率并重算 `α`。**实时路径**上允许调用（无分配、无 `exp` 之外的调用）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sanitise_sample_rate(sample_rate);
        self.alpha_detector = one_pole_alpha(self.params.detector_s, self.sample_rate);
        self.alpha_attack = one_pole_alpha(self.params.attack_s, self.sample_rate);
        self.alpha_release = one_pole_alpha(self.params.release_s, self.sample_rate);
        self.sc_hpf_coeff = sidechain_hpf_coeff(self.params.sidechain_hpf_hz, self.sample_rate);
        self.hold_samples = libm::roundf(self.params.hold_s * self.sample_rate).max(0.0) as u32;
        self.lookahead_frames = lookahead_frames_for(self.params.lookahead_ms, self.sample_rate);
    }

    /// 检波功率已归底且增益回归单位（静音输入下输出与内部状态均不再变化）。
    #[inline]
    pub(crate) fn is_idle_silent(&self) -> bool {
        self.lookahead_frames == 0
            && self.mean_square <= POWER_FLOOR
            && self.gain_lin == 1.0
            && self.sc_hpf_x1_l == 0.0
            && self.sc_hpf_y1_l == 0.0
            && self.sc_hpf_x1_r == 0.0
            && self.sc_hpf_y1_r == 0.0
    }

    /// 清空弹道状态与统计（`mean_square` 回到 0、`level_db` 回到 [`MIN_LEVEL_DB`]、
    pub fn reset(&mut self) {
        self.sc_hpf_x1_l = 0.0;
        self.sc_hpf_y1_l = 0.0;
        self.sc_hpf_x1_r = 0.0;
        self.sc_hpf_y1_r = 0.0;
        self.mean_square = 0.0;
        self.gain_lin = 1.0;
        self.min_gain_lin = 1.0;
        self.hold_samples_left = 0;
        self.lookahead_l.fill(0.0);
        self.lookahead_r.fill(0.0);
        self.lookahead_pos = 0;
        self.max_reduction_db = 0.0;
        self.reductions = 0;
        self.gain_lin_sum = 0.0;
        self.meter_frames = 0;
        self.processed = 0;
    }

    /// 当前参数（已钳到合法域）。
    #[must_use]
    pub const fn params(&self) -> CompressorParams {
        self.params
    }

    /// 当前采样率（Hz）。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 前瞻缓冲引入的延迟（样本数；`lookahead_ms == 0` 时为 `0`）。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        self.lookahead_frames
    }

    /// 光滑后的输入均方估计（线性功率，`≥ 0`）。它是本器件唯一的弹道状态。
    #[must_use]
    pub const fn mean_square(&self) -> f32 {
        self.mean_square
    }

    /// 由 [`Self::mean_square`] 派生的输入电平估计（dBFS，`≥` [`MIN_LEVEL_DB`]）。
    #[must_use]
    pub fn level_db(&self) -> f32 {
        10.0 * libm::log10f(self.mean_square.max(POWER_FLOOR))
    }

    /// 当前**压缩**增益（dB，`≤ 0`）。**不含** makeup。
    #[must_use]
    pub fn gain_db(&self) -> f32 {
        crate::math::gain_to_db(self.gain_lin)
    }

    /// 当前**总**增益（dB）＝ 压缩增益 + makeup。
    #[must_use]
    pub fn total_gain_db(&self) -> f32 {
        crate::math::gain_to_db(self.gain_lin * self.makeup_gain)
    }

    /// 当前压缩增益的线性值（`0 ≤ g ≤ 1`）。
    #[must_use]
    pub const fn gain_linear(&self) -> f32 {
        self.gain_lin
    }

    /// 当前 makeup 的线性值。
    #[must_use]
    pub const fn makeup_linear(&self) -> f32 {
        self.makeup_gain
    }

    /// 全程最大增益衰减（dB，`≥ 0`）。
    #[must_use]
    pub const fn max_reduction_db(&self) -> f32 {
        self.max_reduction_db
    }

    /// 平均增益衰减（dB，`≥ 0`）：逐帧线性增益均值换算 dB
    /// （恒定衰减时与逐帧 dB 均值相等）；未处理过帧时 `None`。
    #[must_use]
    pub fn mean_reduction_db(&self) -> Option<f32> {
        if self.meter_frames == 0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        let mean_gain = (self.gain_lin_sum / self.meter_frames as f64) as f32;
        Some((-crate::math::gain_to_db(mean_gain.clamp(0.0, 1.0))).max(0.0))
    }

    /// 被压过的样本数（`gain_db < 0` 的样本）。
    #[must_use]
    pub const fn reduction_count(&self) -> u64 {
        self.reductions
    }

    /// 已处理样本数（按**声道**计；立体声块计 2 次）。
    #[must_use]
    pub const fn processed_samples(&self) -> u64 {
        self.processed
    }

    /// 针对已钳制参数与有限功率 `ms_clamped >= POWER_FLOOR` 的静态增益计算（零 `sanitised`、零除法）。
    #[inline]
    fn target_gain_for_power(
        ms_clamped: f32,
        threshold_db: f32,
        slope: f32,
        half_knee: f32,
        knee_quad_coeff: f32,
    ) -> f32 {
        /// `10 * log10(2)`：把 `log2f` 换算为功率 dB，比 `log10f` 更快且精度一致。
        const DB_PER_POWER_OCTAVE: f32 = 3.010_3;
        let level_db = (DB_PER_POWER_OCTAVE * libm::log2f(ms_clamped)).max(MIN_LEVEL_DB);
        let over = level_db - threshold_db;
        let target_gain_db = if half_knee <= 0.0 {
            if over <= 0.0 { 0.0 } else { over * slope }
        } else if over <= -half_knee {
            0.0
        } else if over < half_knee {
            let shifted = over + half_knee;
            shifted * shifted * knee_quad_coeff
        } else {
            over * slope
        };
        if target_gain_db == 0.0 {
            1.0
        } else {
            db_to_gain(target_gain_db)
        }
    }

    /// 推进检波器与弹道（步骤 ②–⑥），返回该帧的**总线性增益**。
    #[inline]
    fn advance(&mut self, ms_in: f32) -> f32 {
        // 饱和极端输入功率（防止 +inf 使 mean_square 被清零导致侧链闪避完全失效）。
        const MAX_POWER: f32 = 1.0e18;
        let ms_safe = if ms_in.is_nan() {
            0.0
        } else {
            ms_in.clamp(0.0, MAX_POWER)
        };
        let mean_square = self.mean_square + self.alpha_detector * (ms_safe - self.mean_square);
        self.mean_square = if mean_square.is_finite() && mean_square >= f32::MIN_POSITIVE {
            mean_square.min(MAX_POWER)
        } else if mean_square.is_sign_positive() && !mean_square.is_nan() {
            MAX_POWER
        } else {
            0.0
        };

        let ms_clamped = self.mean_square.max(POWER_FLOOR);
        let target_gain = if self.params.ratio <= 1.0 || ms_clamped <= self.knee_low_power {
            1.0
        } else {
            Self::target_gain_for_power(
                ms_clamped,
                self.params.threshold_db,
                self.slope,
                self.half_knee,
                self.knee_quad_coeff,
            )
        };
        let alpha_gain = if target_gain < self.gain_lin {
            self.hold_samples_left = self.hold_samples;
            self.alpha_attack
        } else if self.hold_samples_left > 0 {
            self.hold_samples_left -= 1;
            0.0
        } else {
            self.alpha_release
        };
        let gain_lin = self.gain_lin + alpha_gain * (target_gain - self.gain_lin);
        self.gain_lin = if gain_lin.is_finite() {
            let clamped = gain_lin.clamp(0.0, 1.0);
            if target_gain == 1.0 && clamped == self.gain_lin {
                1.0
            } else {
                clamped
            }
        } else {
            0.0
        };
        if self.gain_lin < self.min_gain_lin {
            self.min_gain_lin = self.gain_lin;
            self.max_reduction_db = -crate::math::gain_to_db(self.gain_lin);
        }

        if self.gain_lin < 1.0 {
            self.reductions = self.reductions.saturating_add(1);
        }
        self.gain_lin_sum += f64::from(self.gain_lin);
        self.meter_frames = self.meter_frames.saturating_add(1);
        self.processed = self.processed.saturating_add(1);

        self.gain_lin * self.makeup_gain
    }

    /// 推进**一个立体声帧**的检波器与弹道，返回该帧的**总线性增益**——
    #[inline]
    pub fn process_gain_with_key(&mut self, key_left: f32, key_right: f32) -> f32 {
        const MAX_KEY_AMP: f32 = 1.0e9;
        let sanitize_key = |v: f32| {
            if v.is_nan() {
                0.0
            } else {
                v.clamp(-MAX_KEY_AMP, MAX_KEY_AMP)
            }
        };
        let mut kl = sanitize_key(key_left);
        let mut kr = sanitize_key(key_right);
        if self.sc_hpf_coeff > 0.0 {
            let c = self.sc_hpf_coeff;
            kl = step_sc_hpf(kl, c, &mut self.sc_hpf_x1_l, &mut self.sc_hpf_y1_l);
            kr = step_sc_hpf(kr, c, &mut self.sc_hpf_x1_r, &mut self.sc_hpf_y1_r);
        }

        let ms_in = (kl * kl).max(kr * kr);

        self.advance(ms_in)
    }

    /// 推进**一个立体声帧**的检波器与弹道，返回该帧的**总线性增益**。
    #[inline]
    pub fn process_gain(&mut self, left: f32, right: f32) -> f32 {
        let mut l = finite_or_zero(left);
        let mut r = finite_or_zero(right);
        if self.sc_hpf_coeff > 0.0 {
            let c = self.sc_hpf_coeff;
            l = step_sc_hpf(l, c, &mut self.sc_hpf_x1_l, &mut self.sc_hpf_y1_l);
            r = step_sc_hpf(r, c, &mut self.sc_hpf_x1_r, &mut self.sc_hpf_y1_r);
        }

        let ms_in = (l * l).max(r * r);

        self.advance(ms_in)
    }

    /// 通道条用立体声块原地压缩（寄存器驻留弹道状态，块末一次性更新 `max_reduction_db`）。
    #[inline]
    pub(crate) fn process_stereo_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        let ratio_active = self.params.ratio > 1.0;
        let threshold_db = self.params.threshold_db;
        let slope = self.slope;
        let half_knee = self.half_knee;
        let knee_quad_coeff = self.knee_quad_coeff;
        let alpha_detector = self.alpha_detector;
        let alpha_attack = self.alpha_attack;
        let alpha_release = self.alpha_release;
        let hold_samples = self.hold_samples;
        let mut hold_samples_left = self.hold_samples_left;
        let knee_low_power = self.knee_low_power;
        let makeup_gain = self.makeup_gain;
        let mix = self.params.mix;
        let _dry_mix = 1.0 - mix;
        let mut mean_square = self.mean_square;
        let mut gain_lin = self.gain_lin;
        let prev_min_gain_lin = self.min_gain_lin;
        let mut min_gain_lin = prev_min_gain_lin;
        let sc_hpf_coeff = self.sc_hpf_coeff;
        let mut sc_x1_l = self.sc_hpf_x1_l;
        let mut sc_y1_l = self.sc_hpf_y1_l;
        let mut sc_x1_r = self.sc_hpf_x1_r;
        let mut sc_y1_r = self.sc_hpf_y1_r;
        let mut reductions = self.reductions;
        let mut gain_lin_sum = self.gain_lin_sum;
        let mut meter_frames = self.meter_frames;
        let mut processed = self.processed;

        let lookahead_frames = self.lookahead_frames;
        let mut lookahead_pos = self.lookahead_pos;
        if !ratio_active && gain_lin == 1.0 && lookahead_frames == 0 {
            let n = left.len().min(right.len());
            for (&l_raw, &r_raw) in left[..n].iter().zip(right[..n].iter()) {
                let mut l = finite_or_zero(l_raw);
                let mut r = finite_or_zero(r_raw);
                if sc_hpf_coeff > 0.0 {
                    l = step_sc_hpf(l, sc_hpf_coeff, &mut sc_x1_l, &mut sc_y1_l);
                    r = step_sc_hpf(r, sc_hpf_coeff, &mut sc_x1_r, &mut sc_y1_r);
                }
                let ms_in = (l * l).max(r * r);
                let ms = mean_square + alpha_detector * (ms_in - mean_square);
                mean_square = if ms.is_finite() && ms >= f32::MIN_POSITIVE {
                    ms
                } else {
                    0.0
                };
            }
            processed = processed.saturating_add(n as u64);
            gain_lin_sum += n as f64;
            meter_frames = meter_frames.saturating_add(n as u64);
            if makeup_gain != 1.0 && mix > 0.0 {
                let eff_gain = _dry_mix + mix * makeup_gain;
                let (lc, lc_rem) = left[..n].as_chunks_mut::<4>();
                let (rc, rc_rem) = right[..n].as_chunks_mut::<4>();
                for (l4, r4) in lc.iter_mut().zip(rc.iter_mut()) {
                    l4[0] *= eff_gain;
                    l4[1] *= eff_gain;
                    l4[2] *= eff_gain;
                    l4[3] *= eff_gain;
                    r4[0] *= eff_gain;
                    r4[1] *= eff_gain;
                    r4[2] *= eff_gain;
                    r4[3] *= eff_gain;
                }
                for (l, r) in lc_rem.iter_mut().zip(rc_rem.iter_mut()) {
                    *l *= eff_gain;
                    *r *= eff_gain;
                }
            }
        } else {
            for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
                let mut l = finite_or_zero(*l_slot);
                let mut r = finite_or_zero(*r_slot);
                if sc_hpf_coeff > 0.0 {
                    l = step_sc_hpf(l, sc_hpf_coeff, &mut sc_x1_l, &mut sc_y1_l);
                    r = step_sc_hpf(r, sc_hpf_coeff, &mut sc_x1_r, &mut sc_y1_r);
                }
                let ms_in = (l * l).max(r * r);
                let ms = mean_square + alpha_detector * (ms_in - mean_square);
                mean_square = if ms.is_finite() && ms >= f32::MIN_POSITIVE {
                    ms
                } else {
                    0.0
                };
                let ms_clamped = mean_square.max(POWER_FLOOR);
                let target_gain = if !ratio_active || ms_clamped <= knee_low_power {
                    1.0
                } else {
                    Self::target_gain_for_power(
                        ms_clamped,
                        threshold_db,
                        slope,
                        half_knee,
                        knee_quad_coeff,
                    )
                };
                let alpha_gain = if target_gain < gain_lin {
                    hold_samples_left = hold_samples;
                    alpha_attack
                } else if hold_samples_left > 0 {
                    hold_samples_left -= 1;
                    0.0
                } else {
                    alpha_release
                };
                let next_gain = gain_lin + alpha_gain * (target_gain - gain_lin);
                gain_lin = if next_gain.is_finite() {
                    let clamped = next_gain.clamp(0.0, 1.0);
                    if target_gain == 1.0 && clamped == gain_lin {
                        1.0
                    } else {
                        clamped
                    }
                } else {
                    0.0
                };
                if gain_lin < min_gain_lin {
                    min_gain_lin = gain_lin;
                }
                if gain_lin < 1.0 {
                    reductions = reductions.saturating_add(1);
                }
                gain_lin_sum += f64::from(gain_lin);
                meter_frames = meter_frames.saturating_add(1);
                processed = processed.saturating_add(1);
                let gain = _dry_mix + mix * (gain_lin * makeup_gain);
                if lookahead_frames > 0 {
                    let read_pos = lookahead_pos.wrapping_sub(lookahead_frames) & LOOKAHEAD_MASK;
                    let dl = self.lookahead_l[read_pos];
                    let dr = self.lookahead_r[read_pos];
                    self.lookahead_l[lookahead_pos] = *l_slot;
                    self.lookahead_r[lookahead_pos] = *r_slot;
                    lookahead_pos = (lookahead_pos + 1) & LOOKAHEAD_MASK;
                    *l_slot = dl * gain;
                    *r_slot = dr * gain;
                } else {
                    *l_slot *= gain;
                    *r_slot *= gain;
                }
            }
        }

        self.lookahead_pos = lookahead_pos;
        self.sc_hpf_x1_l = sc_x1_l;
        self.sc_hpf_y1_l = sc_y1_l;
        self.sc_hpf_x1_r = sc_x1_r;
        self.sc_hpf_y1_r = sc_y1_r;
        self.mean_square = mean_square;
        self.gain_lin = gain_lin;
        self.hold_samples_left = hold_samples_left;
        if min_gain_lin < prev_min_gain_lin {
            self.min_gain_lin = min_gain_lin;
            self.max_reduction_db = -crate::math::gain_to_db(min_gain_lin);
        }
        self.reductions = reductions;
        self.gain_lin_sum = gain_lin_sum;
        self.meter_frames = meter_frames;
        self.processed = processed;
    }

    /// 通道条用键控立体声块原地压缩（寄存器驻留弹道状态，块末一次性更新 `max_reduction_db`）。
    #[inline]
    pub(crate) fn process_stereo_with_key_block(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        key_left: &[f32],
        key_right: &[f32],
    ) {
        let ratio_active = self.params.ratio > 1.0;
        let threshold_db = self.params.threshold_db;
        let slope = self.slope;
        let half_knee = self.half_knee;
        let knee_quad_coeff = self.knee_quad_coeff;
        let alpha_detector = self.alpha_detector;
        let alpha_attack = self.alpha_attack;
        let alpha_release = self.alpha_release;
        let hold_samples = self.hold_samples;
        let mut hold_samples_left = self.hold_samples_left;
        let knee_low_power = self.knee_low_power;
        let makeup_gain = self.makeup_gain;
        let mix = self.params.mix;
        let _dry_mix = 1.0 - mix;
        let mut mean_square = self.mean_square;
        let mut gain_lin = self.gain_lin;
        let prev_min_gain_lin = self.min_gain_lin;
        let mut min_gain_lin = prev_min_gain_lin;
        let sc_hpf_coeff = self.sc_hpf_coeff;
        let mut sc_x1_l = self.sc_hpf_x1_l;
        let mut sc_y1_l = self.sc_hpf_y1_l;
        let mut sc_x1_r = self.sc_hpf_x1_r;
        let mut sc_y1_r = self.sc_hpf_y1_r;
        let mut reductions = self.reductions;
        let mut gain_lin_sum = self.gain_lin_sum;
        let mut meter_frames = self.meter_frames;
        let mut processed = self.processed;

        let mut lookahead_pos = self.lookahead_pos;
        let lookahead_frames = self.lookahead_frames;
        for (((l_slot, r_slot), &kl_raw), &kr_raw) in left
            .iter_mut()
            .zip(right.iter_mut())
            .zip(key_left.iter())
            .zip(key_right.iter())
        {
            let mut kl = finite_or_zero(kl_raw);
            let mut kr = finite_or_zero(kr_raw);
            if sc_hpf_coeff > 0.0 {
                kl = step_sc_hpf(kl, sc_hpf_coeff, &mut sc_x1_l, &mut sc_y1_l);
                kr = step_sc_hpf(kr, sc_hpf_coeff, &mut sc_x1_r, &mut sc_y1_r);
            }
            let ms_in = (kl * kl).max(kr * kr);
            let ms = mean_square + alpha_detector * (ms_in - mean_square);
            mean_square = if ms.is_finite() && ms >= f32::MIN_POSITIVE {
                ms
            } else {
                0.0
            };
            let ms_clamped = mean_square.max(POWER_FLOOR);
            let target_gain = if !ratio_active || ms_clamped <= knee_low_power {
                1.0
            } else {
                Self::target_gain_for_power(
                    ms_clamped,
                    threshold_db,
                    slope,
                    half_knee,
                    knee_quad_coeff,
                )
            };
            let alpha_gain = if target_gain < gain_lin {
                hold_samples_left = hold_samples;
                alpha_attack
            } else if hold_samples_left > 0 {
                hold_samples_left -= 1;
                0.0
            } else {
                alpha_release
            };
            let next_gain = gain_lin + alpha_gain * (target_gain - gain_lin);
            gain_lin = if next_gain.is_finite() {
                let clamped = next_gain.clamp(0.0, 1.0);
                if target_gain == 1.0 && clamped == gain_lin {
                    1.0
                } else {
                    clamped
                }
            } else {
                0.0
            };
            if gain_lin < min_gain_lin {
                min_gain_lin = gain_lin;
            }
            if gain_lin < 1.0 {
                reductions = reductions.saturating_add(1);
            }
            gain_lin_sum += f64::from(gain_lin);
            meter_frames = meter_frames.saturating_add(1);
            processed = processed.saturating_add(1);
            let gain = _dry_mix + mix * (gain_lin * makeup_gain);
            if lookahead_frames > 0 {
                let read_pos = lookahead_pos.wrapping_sub(lookahead_frames) & LOOKAHEAD_MASK;
                let dl = self.lookahead_l[read_pos];
                let dr = self.lookahead_r[read_pos];
                self.lookahead_l[lookahead_pos] = *l_slot;
                self.lookahead_r[lookahead_pos] = *r_slot;
                lookahead_pos = (lookahead_pos + 1) & LOOKAHEAD_MASK;
                *l_slot = dl * gain;
                *r_slot = dr * gain;
            } else {
                *l_slot *= gain;
                *r_slot *= gain;
            }
        }

        self.lookahead_pos = lookahead_pos;
        self.sc_hpf_x1_l = sc_x1_l;
        self.sc_hpf_y1_l = sc_y1_l;
        self.sc_hpf_x1_r = sc_x1_r;
        self.sc_hpf_y1_r = sc_y1_r;
        self.mean_square = mean_square;
        self.gain_lin = gain_lin;
        self.hold_samples_left = hold_samples_left;
        if min_gain_lin < prev_min_gain_lin {
            self.min_gain_lin = min_gain_lin;
            self.max_reduction_db = -crate::math::gain_to_db(min_gain_lin);
        }
        self.reductions = reductions;
        self.gain_lin_sum = gain_lin_sum;
        self.meter_frames = meter_frames;
        self.processed = processed;
    }

    /// 原地处理一个立体声块（两个切片必须等长）。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        let frames = left.len().min(right.len());
        if self.lookahead_frames == 0
            && self.mean_square == 0.0
            && self.gain_lin == 1.0
            && self.sc_hpf_x1_l == 0.0
            && self.sc_hpf_y1_l == 0.0
            && self.sc_hpf_x1_r == 0.0
            && self.sc_hpf_y1_r == 0.0
            && left[..frames]
                .iter()
                .zip(right[..frames].iter())
                .all(|(&l, &r)| finite_or_zero(l) == 0.0 && finite_or_zero(r) == 0.0)
        {
            left[..frames].fill(0.0);
            right[..frames].fill(0.0);
            self.processed = self.processed.saturating_add(frames as u64);
            self.gain_lin_sum += frames as f64;
            self.meter_frames = self.meter_frames.saturating_add(frames as u64);
            return frames;
        }
        let ratio_active = self.params.ratio > 1.0;
        let threshold_db = self.params.threshold_db;
        let slope = self.slope;
        let half_knee = self.half_knee;
        let knee_quad_coeff = self.knee_quad_coeff;
        let alpha_detector = self.alpha_detector;
        let alpha_attack = self.alpha_attack;
        let alpha_release = self.alpha_release;
        let hold_samples = self.hold_samples;
        let mut hold_samples_left = self.hold_samples_left;
        let knee_low_power = self.knee_low_power;
        let makeup_gain = self.makeup_gain;
        let mut mean_square = self.mean_square;
        let mut gain_lin = self.gain_lin;
        let prev_min_gain_lin = self.min_gain_lin;
        let mut min_gain_lin = prev_min_gain_lin;
        let sc_hpf_coeff = self.sc_hpf_coeff;
        let mut sc_x1_l = self.sc_hpf_x1_l;
        let mut sc_y1_l = self.sc_hpf_y1_l;
        let mut sc_x1_r = self.sc_hpf_x1_r;
        let mut sc_y1_r = self.sc_hpf_y1_r;
        let mut reductions = self.reductions;
        let mut gain_lin_sum = self.gain_lin_sum;
        let mut meter_frames = self.meter_frames;

        let lookahead_frames = self.lookahead_frames;
        let mut lookahead_pos = self.lookahead_pos;
        for (l_slot, r_slot) in left[..frames].iter_mut().zip(&mut right[..frames]) {
            let mut l = finite_or_zero(*l_slot);
            let mut r = finite_or_zero(*r_slot);
            if sc_hpf_coeff > 0.0 {
                l = step_sc_hpf(l, sc_hpf_coeff, &mut sc_x1_l, &mut sc_y1_l);
                r = step_sc_hpf(r, sc_hpf_coeff, &mut sc_x1_r, &mut sc_y1_r);
            }
            let ms_in = (l * l).max(r * r);
            let ms = mean_square + alpha_detector * (ms_in - mean_square);
            mean_square = if ms.is_finite() && ms >= f32::MIN_POSITIVE {
                ms
            } else {
                0.0
            };
            let ms_clamped = mean_square.max(POWER_FLOOR);
            let target_gain = if !ratio_active || ms_clamped <= knee_low_power {
                1.0
            } else {
                Self::target_gain_for_power(
                    ms_clamped,
                    threshold_db,
                    slope,
                    half_knee,
                    knee_quad_coeff,
                )
            };
            let alpha_gain = if target_gain < gain_lin {
                hold_samples_left = hold_samples;
                alpha_attack
            } else if hold_samples_left > 0 {
                hold_samples_left -= 1;
                0.0
            } else {
                alpha_release
            };
            let next_gain = gain_lin + alpha_gain * (target_gain - gain_lin);
            gain_lin = if next_gain.is_finite() {
                let clamped = next_gain.clamp(0.0, 1.0);
                if target_gain == 1.0 && clamped == gain_lin {
                    1.0
                } else {
                    clamped
                }
            } else {
                0.0
            };
            if gain_lin < min_gain_lin {
                min_gain_lin = gain_lin;
            }
            if gain_lin < 1.0 {
                reductions = reductions.saturating_add(1);
            }
            gain_lin_sum += f64::from(gain_lin);
            meter_frames = meter_frames.saturating_add(1);
            let gain = gain_lin * makeup_gain;
            if lookahead_frames > 0 {
                let read_pos = lookahead_pos.wrapping_sub(lookahead_frames) & LOOKAHEAD_MASK;
                let dl = self.lookahead_l[read_pos];
                let dr = self.lookahead_r[read_pos];
                self.lookahead_l[lookahead_pos] = *l_slot;
                self.lookahead_r[lookahead_pos] = *r_slot;
                lookahead_pos = (lookahead_pos + 1) & LOOKAHEAD_MASK;
                *l_slot = output_sample(dl, gain);
                *r_slot = output_sample(dr, gain);
            } else {
                *l_slot = output_sample(*l_slot, gain);
                *r_slot = output_sample(*r_slot, gain);
            }
        }

        self.lookahead_pos = lookahead_pos;
        self.sc_hpf_x1_l = sc_x1_l;
        self.sc_hpf_y1_l = sc_y1_l;
        self.sc_hpf_x1_r = sc_x1_r;
        self.sc_hpf_y1_r = sc_y1_r;
        self.mean_square = mean_square;
        self.gain_lin = gain_lin;
        self.hold_samples_left = hold_samples_left;
        if min_gain_lin < prev_min_gain_lin {
            self.min_gain_lin = min_gain_lin;
            self.max_reduction_db = -crate::math::gain_to_db(min_gain_lin);
        }
        self.reductions = reductions;
        self.gain_lin_sum = gain_lin_sum;
        self.meter_frames = meter_frames;
        self.processed = self
            .processed
            .saturating_add((frames as u64).saturating_mul(2));
        frames
    }

    /// 原地处理一个**单声道**块。
    pub fn process_mono(&mut self, samples: &mut [f32]) -> usize {
        if self.lookahead_frames == 0
            && self.mean_square == 0.0
            && self.gain_lin == 1.0
            && self.sc_hpf_x1_l == 0.0
            && self.sc_hpf_y1_l == 0.0
            && samples.iter().all(|&s| finite_or_zero(s) == 0.0)
        {
            samples.fill(0.0);
            self.processed = self.processed.saturating_add(samples.len() as u64);
            self.gain_lin_sum += samples.len() as f64;
            self.meter_frames = self.meter_frames.saturating_add(samples.len() as u64);
            return samples.len();
        }
        let ratio_active = self.params.ratio > 1.0;
        let threshold_db = self.params.threshold_db;
        let slope = self.slope;
        let half_knee = self.half_knee;
        let knee_quad_coeff = self.knee_quad_coeff;
        let alpha_detector = self.alpha_detector;
        let alpha_attack = self.alpha_attack;
        let alpha_release = self.alpha_release;
        let hold_samples = self.hold_samples;
        let mut hold_samples_left = self.hold_samples_left;
        let knee_low_power = self.knee_low_power;
        let makeup_gain = self.makeup_gain;
        let mut mean_square = self.mean_square;
        let mut gain_lin = self.gain_lin;
        let prev_min_gain_lin = self.min_gain_lin;
        let mut min_gain_lin = prev_min_gain_lin;
        let sc_hpf_coeff = self.sc_hpf_coeff;
        let mut sc_x1_l = self.sc_hpf_x1_l;
        let mut sc_y1_l = self.sc_hpf_y1_l;
        let mut reductions = self.reductions;
        let mut gain_lin_sum = self.gain_lin_sum;
        let mut meter_frames = self.meter_frames;

        let lookahead_frames = self.lookahead_frames;
        let mut lookahead_pos = self.lookahead_pos;
        for sample in samples.iter_mut() {
            let mut s = finite_or_zero(*sample);
            if sc_hpf_coeff > 0.0 {
                s = step_sc_hpf(s, sc_hpf_coeff, &mut sc_x1_l, &mut sc_y1_l);
            }
            let ms_in = s * s;
            let ms = mean_square + alpha_detector * (ms_in - mean_square);
            mean_square = if ms.is_finite() && ms >= f32::MIN_POSITIVE {
                ms
            } else {
                0.0
            };
            let ms_clamped = mean_square.max(POWER_FLOOR);
            let target_gain = if !ratio_active || ms_clamped <= knee_low_power {
                1.0
            } else {
                Self::target_gain_for_power(
                    ms_clamped,
                    threshold_db,
                    slope,
                    half_knee,
                    knee_quad_coeff,
                )
            };
            let alpha_gain = if target_gain < gain_lin {
                hold_samples_left = hold_samples;
                alpha_attack
            } else if hold_samples_left > 0 {
                hold_samples_left -= 1;
                0.0
            } else {
                alpha_release
            };
            let next_gain = gain_lin + alpha_gain * (target_gain - gain_lin);
            gain_lin = if next_gain.is_finite() {
                let clamped = next_gain.clamp(0.0, 1.0);
                if target_gain == 1.0 && clamped == gain_lin {
                    1.0
                } else {
                    clamped
                }
            } else {
                0.0
            };
            if gain_lin < min_gain_lin {
                min_gain_lin = gain_lin;
            }
            if gain_lin < 1.0 {
                reductions = reductions.saturating_add(1);
            }
            gain_lin_sum += f64::from(gain_lin);
            meter_frames = meter_frames.saturating_add(1);
            let gain = gain_lin * makeup_gain;
            if lookahead_frames > 0 {
                let read_pos = lookahead_pos.wrapping_sub(lookahead_frames) & LOOKAHEAD_MASK;
                let ds = self.lookahead_l[read_pos];
                self.lookahead_l[lookahead_pos] = *sample;
                lookahead_pos = (lookahead_pos + 1) & LOOKAHEAD_MASK;
                *sample = output_sample(ds, gain);
            } else {
                *sample = output_sample(*sample, gain);
            }
        }

        self.lookahead_pos = lookahead_pos;
        self.sc_hpf_x1_l = sc_x1_l;
        self.sc_hpf_y1_l = sc_y1_l;
        self.mean_square = mean_square;
        self.gain_lin = gain_lin;
        self.hold_samples_left = hold_samples_left;
        if min_gain_lin < prev_min_gain_lin {
            self.min_gain_lin = min_gain_lin;
            self.max_reduction_db = -crate::math::gain_to_db(min_gain_lin);
        }
        self.reductions = reductions;
        self.gain_lin_sum = gain_lin_sum;
        self.meter_frames = meter_frames;
        self.processed = self.processed.saturating_add(samples.len() as u64);
        samples.len()
    }
}

impl Default for Compressor {
    /// [`CompressorParams::DEFAULT`] @ 48 kHz。
    fn default() -> Self {
        Self::new(CompressorParams::DEFAULT, crate::DEFAULT_SAMPLE_RATE_F32)
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn key_mode_respects_parallel_mix_and_dry_bypass() {
        let params_dry = CompressorParams {
            threshold_db: -24.0,
            ratio: 8.0,
            attack_s: 0.0005,
            release_s: 0.04,
            makeup_db: 6.0,
            mix: 0.0,
            ..CompressorParams::DEFAULT
        };
        let params_half = CompressorParams {
            mix: 0.5,
            ..params_dry
        };
        let params_wet = CompressorParams {
            mix: 1.0,
            ..params_dry
        };
        let n = 512;
        let prog_l = vec![0.4_f32; n];
        let prog_r = vec![-0.4_f32; n];
        let key_l = vec![0.9_f32; n];
        let key_r = vec![0.9_f32; n];

        let mut dry_l = prog_l.clone();
        let mut dry_r = prog_r.clone();
        let mut c_dry = Compressor::new(params_dry, 48_000.0);
        c_dry.process_stereo_with_key_block(&mut dry_l, &mut dry_r, &key_l, &key_r);
        assert_eq!(
            dry_l, prog_l,
            "mix=0.0 in keyed mode must pass dry signal unchanged"
        );
        assert_eq!(
            dry_r, prog_r,
            "mix=0.0 in keyed mode must pass dry signal unchanged"
        );

        let mut half_l = prog_l.clone();
        let mut half_r = prog_r.clone();
        let mut c_half = Compressor::new(params_half, 48_000.0);
        c_half.process_stereo_with_key_block(&mut half_l, &mut half_r, &key_l, &key_r);

        let mut wet_l = prog_l.clone();
        let mut wet_r = prog_r.clone();
        let mut c_wet = Compressor::new(params_wet, 48_000.0);
        c_wet.process_stereo_with_key_block(&mut wet_l, &mut wet_r, &key_l, &key_r);

        for i in 0..n {
            let expected = 0.5 * prog_l[i] + 0.5 * wet_l[i];
            assert!(
                (half_l[i] - expected).abs() < 1e-6,
                "mix=0.5 sample {i}: got {}, expected {expected}",
                half_l[i]
            );
        }
    }

    use super::*;
    use crate::test_util::assert_close;

    #[test]
    fn static_curve_default_params() {
        // DEFAULT: threshold -12 dBFS, ratio 4:1, knee 6 dB.
        // Expected values are exact rationals from the transfer curve.
        let p = CompressorParams::DEFAULT;
        let cases: &[(f32, f32)] = &[
            (-24.0, 0.0),
            (-18.0, 0.0),
            (-15.0, 0.0),
            (-12.0, -0.5625),
            (-9.0, -2.25),
            (-6.0, -4.5),
            (0.0, -9.0),
            (12.0, -18.0),
        ];
        for &(level, gain) in cases {
            assert_close(gain_db_for(level, p), gain, 1e-4);
            assert_close(output_db_for(level, p), level + gain, 1e-4);
        }
    }

    #[test]
    fn static_curve_hard_knee_ratio_one_and_nonfinite() {
        let hard = CompressorParams {
            knee_db: 0.0,
            ..CompressorParams::DEFAULT
        };
        assert_close(gain_db_for(-18.0, hard), 0.0, 1e-6);
        assert_close(gain_db_for(-12.0, hard), 0.0, 1e-6);
        assert_close(gain_db_for(-6.0, hard), -4.5, 1e-4);
        assert_close(gain_db_for(0.0, hard), -9.0, 1e-4);
        let transparent = CompressorParams {
            ratio: 1.0,
            ..CompressorParams::DEFAULT
        };
        assert_close(gain_db_for(-6.0, transparent), 0.0, 1e-6);
        assert_close(gain_db_for(0.0, transparent), 0.0, 1e-6);
        assert_eq!(gain_db_for(f32::NAN, CompressorParams::DEFAULT), 0.0);
        assert_eq!(
            output_db_for(f32::NAN, CompressorParams::DEFAULT),
            MIN_LEVEL_DB
        );
    }

    #[test]
    fn steady_state_gain_matches_static_curve() {
        // Constant 0.5 stereo => mean square 0.25, level -6.0206 dBFS;
        // static gain -4.48455 dB. 1 s at 48 kHz settles the 5 ms detector
        // and 10 ms attack ballistics. This pins the ed7e091b2 precomputed
        // slope / half_knee / knee_quad_coeff path against the static curve.
        let mut comp = Compressor::new(CompressorParams::DEFAULT, 48_000.0);
        for _ in 0..48_000 {
            comp.process_gain(0.5, 0.5);
        }
        assert_close(comp.level_db(), -6.0206, 0.01);
        assert_close(comp.gain_db(), -4.48455, 0.05);
        assert_close(comp.max_reduction_db(), 4.48455, 0.05);
        assert!(comp.reduction_count() > 0);
    }

    #[test]
    fn below_threshold_stays_transparent() {
        let mut comp = Compressor::new(CompressorParams::DEFAULT, 48_000.0);
        for _ in 0..48_000 {
            comp.process_gain(0.01, 0.01); // -40 dBFS, far below threshold
        }
        assert_close(comp.gain_db(), 0.0, 1e-6);
        assert_eq!(comp.reduction_count(), 0);
    }
    #[test]
    fn external_key_triggers_duck() {
        // 侧链 ducking 的核心判据：压缩器用**外部 key**（如人声）检波。
        // 强 key ⇒ 低增益（把吉他压下去）；弱 key ⇒ 单位增益。
        let mut comp = Compressor::new(CompressorParams::DEFAULT, 48_000.0);
        let mut last_gain = 1.0_f32;
        for _ in 0..48_000 {
            // key = 强信号 (0 dBFS)，program 增益由调用方施加。
            last_gain = comp.process_gain_with_key(1.0, 1.0);
        }
        assert!(
            last_gain < 0.7,
            "外部强 key 应触发 ducking（增益 < 0.7），实际 {last_gain}"
        );
        assert!(comp.reduction_count() > 0, "应记录到增益衰减");

        // 对照：弱 key ⇒ 不压缩。
        let mut comp2 = Compressor::new(CompressorParams::DEFAULT, 48_000.0);
        let mut gain2 = 1.0_f32;
        for _ in 0..48_000 {
            gain2 = comp2.process_gain_with_key(0.001, 0.001);
        }
        assert!(
            (gain2 - 1.0).abs() < 1e-6,
            "弱 key 不应触发压缩，实际 {gain2}"
        );
    }

    #[test]
    fn sidechain_hpf_reduces_sub_bass_pumping_on_midrange() {
        // 45 Hz 强超低频（0 dBFS 峰值）单独输入时：
        // - 关闭 SC-HPF 应触发显著压缩；
        // - 开启 150 Hz SC-HPF 应大幅减弱检波器对该超低频的响应，但主音频路径不被高通滤波。
        let sr = 48_000.0_f32;
        let n = 24_000;
        let make_sub = || -> (Vec<f32>, Vec<f32>) {
            let s: Vec<f32> = (0..n)
                .map(|i| 0.8 * (core::f32::consts::TAU * 45.0 * i as f32 / sr).sin())
                .collect();
            (s.clone(), s)
        };
        let mut comp_off = Compressor::new(
            CompressorParams {
                threshold_db: -18.0,
                ratio: 6.0,
                sidechain_hpf_hz: 0.0,
                ..CompressorParams::DEFAULT
            },
            sr,
        );
        let (mut l_off, mut r_off) = make_sub();
        comp_off.process_stereo(&mut l_off, &mut r_off);

        let mut comp_hpf = Compressor::new(
            CompressorParams {
                threshold_db: -18.0,
                ratio: 6.0,
                sidechain_hpf_hz: 150.0,
                ..CompressorParams::DEFAULT
            },
            sr,
        );
        let (mut l_hpf, mut r_hpf) = make_sub();
        comp_hpf.process_stereo(&mut l_hpf, &mut r_hpf);

        assert!(
            comp_off.max_reduction_db() - comp_hpf.max_reduction_db() > 5.0,
            "150 Hz SC-HPF 应显著减轻 45 Hz 超低频触发的压缩（off={:.2} dB vs hpf={:.2} dB）",
            comp_off.max_reduction_db(),
            comp_hpf.max_reduction_db(),
        );

        // 对照：1 kHz 信号应几乎不受 150 Hz SC-HPF 影响。
        let make_mid = || -> (Vec<f32>, Vec<f32>) {
            let s: Vec<f32> = (0..n)
                .map(|i| 0.8 * (core::f32::consts::TAU * 1000.0 * i as f32 / sr).sin())
                .collect();
            (s.clone(), s)
        };
        comp_off.reset();
        comp_hpf.reset();
        let (mut ml_off, mut mr_off) = make_mid();
        let (mut ml_hpf, mut mr_hpf) = make_mid();
        comp_off.process_stereo(&mut ml_off, &mut mr_off);
        comp_hpf.process_stereo(&mut ml_hpf, &mut mr_hpf);
        assert!(
            (comp_off.max_reduction_db() - comp_hpf.max_reduction_db()).abs() < 0.3,
            "1 kHz 信号压缩深度应基本一致（off={:.2} dB vs hpf={:.2} dB）",
            comp_off.max_reduction_db(),
            comp_hpf.max_reduction_db(),
        );
    }

    #[test]
    fn sidechain_hpf_zero_is_bit_exact_bypass() {
        let p = CompressorParams {
            sidechain_hpf_hz: -10.0,
            ..CompressorParams::DEFAULT
        }
        .sanitised();
        assert_eq!(p.sidechain_hpf_hz, 0.0);

        let p_hi = CompressorParams {
            sidechain_hpf_hz: 999.0,
            ..CompressorParams::DEFAULT
        }
        .sanitised();
        assert_eq!(p_hi.sidechain_hpf_hz, MAX_SIDECHAIN_HPF_HZ);

        let p_lo = CompressorParams {
            sidechain_hpf_hz: 5.0,
            ..CompressorParams::DEFAULT
        }
        .sanitised();
        assert_eq!(p_lo.sidechain_hpf_hz, MIN_SIDECHAIN_HPF_HZ);
    }
}
