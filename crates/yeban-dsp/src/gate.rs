//! 噪声门 (Noise Gate) 与 扩展器 (Expander) 及 专用闪避 (Ducker)。[ARCH-RT-001] [ARCH-DET-001] [ARCH-DSP-001]

use crate::math::{db_to_gain, finite_or_zero, gain_to_db};
use crate::shaping::Biquad;

/// 噪声门工作模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GateMode {
    /// 经典噪声门：低于阈值时彻底或深度压低底噪与串音。
    #[default]
    Gate,
    /// 向下扩展器：低于阈值时按比率平滑衰减，用于更自然的动态收敛。
    Expander,
    /// 侧链闪避器（G-S3）：当键信号高于阈值时闪避压低节目信号。
    Ducker,
}

/// 检波口径。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GateDetector {
    /// 峰值检波：对打击乐瞬态响应极快，开门迅速。
    #[default]
    Peak,
    /// 均方根 (RMS) 检波：平滑感知电平，适合人声与持续乐器。
    Rms,
}

/// 噪声门参数的**唯一**事实源：定义域与缺省值。
///
/// `NoiseGateParams::DEFAULT`、[`NoiseGateParams::sanitised`] 的钳制与兜底，以及
/// MCP 效果器参数契约里的 `min`/`max`/`default`（经 `yeban-model::effect_defaults`
/// 转发）都读这批常量 —— 引擎与契约不再各写一份字面量（T-FIX-2017160，
/// 审计 T-AUDIT-20261212-359）。
pub mod spec {
    /// 开门阈值（dBFS）：`(下界, 上界)` 与缺省。
    pub const THRESHOLD_DB: (f32, f32) = (-80.0, 0.0);
    /// 开门阈值缺省（dBFS）。
    pub const THRESHOLD_DB_DEFAULT: f32 = -40.0;
    /// 最大衰减下限（dB，负数）：`(下界, 上界)` 与缺省。
    pub const RANGE_DB: (f32, f32) = (-96.0, 0.0);
    /// 最大衰减下限缺省（dB）。
    pub const RANGE_DB_DEFAULT: f32 = -80.0;
    /// 关门/扩展比率（`:1`）：`(下界, 上界)` 与缺省。
    pub const RATIO: (f32, f32) = (1.0, 100.0);
    /// 比率缺省（`:1`）。
    pub const RATIO_DEFAULT: f32 = 20.0;
    /// 起振开门时间（秒）：`(下界, 上界)` 与缺省。
    pub const ATTACK_S: (f32, f32) = (0.0001, 0.1);
    /// 起振时间缺省（秒）。
    pub const ATTACK_S_DEFAULT: f32 = 0.001;
    /// 保持开门时间（秒）：`(下界, 上界)` 与缺省。
    pub const HOLD_S: (f32, f32) = (0.0, 1.0);
    /// 保持时间缺省（秒）。
    pub const HOLD_S_DEFAULT: f32 = 0.020;
    /// 释放关门时间（秒）：`(下界, 上界)` 与缺省。
    pub const RELEASE_S: (f32, f32) = (0.005, 2.0);
    /// 释放时间缺省（秒）。
    pub const RELEASE_S_DEFAULT: f32 = 0.100;
    /// 关门迟滞（dB）：`(下界, 上界)` 与缺省。
    pub const HYSTERESIS_DB: (f32, f32) = (0.0, 12.0);
    /// 迟滞缺省（dB）。
    pub const HYSTERESIS_DB_DEFAULT: f32 = 2.0;
    /// 侧链高通截止（Hz）：`(下界, 上界)`；`< 20.0`（含缺省 `0.0`）视为旁通。
    pub const HPF_HZ: (f32, f32) = (0.0, 2000.0);
    /// 侧链高通缺省（Hz，`0` = 旁通）。
    pub const HPF_HZ_DEFAULT: f32 = 0.0;
    /// 侧链低通截止（Hz）：`(下界, 上界)`；`>= 上界` 视为旁通。
    pub const LPF_HZ: (f32, f32) = (200.0, 20000.0);
    /// 侧链低通缺省（Hz，取上界 = 旁通）。
    pub const LPF_HZ_DEFAULT: f32 = 20000.0;
}

/// 噪声门/扩展器参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseGateParams {
    /// 开门阈值（dBFS）。范围 [-80.0, 0.0]，默认 -40.0。
    pub threshold_db: f32,
    /// 最大衰减量/下限范围（dB，负数）。范围 [-96.0, 0.0]，默认 -80.0。
    pub range_db: f32,
    /// 扩展/关门斜率比率。范围 [1.0, 100.0]，Gate 默认 20.0，Expander 默认 2.0。
    pub ratio: f32,
    /// 起振开门时间（秒）。范围 [0.0001, 0.1]（0.1 ms – 100 ms），默认 0.001 (1 ms)。
    pub attack_s: f32,
    /// 保持时间（秒）：信号落回阈值后保持开门的时间，防抖防爆音。
    pub hold_s: f32,
    /// 释放关门时间（秒）。范围 [0.005, 2.0]（5 ms – 2000 ms），默认 0.100 (100 ms)。
    pub release_s: f32,
    /// 迟滞量（dB）：关门阈值相对于开门阈值的额外下潜量，防临界震荡。
    pub hysteresis_db: f32,
    /// 侧链高通滤波截止频率（Hz，G-S2）。<= 20.0 视为旁通。范围 [20.0, 2000.0]，默认 0.0 (旁通)。
    pub hpf_hz: f32,
    /// 侧链低通滤波截止频率（Hz，G-S2）。>= 20000.0 视为旁通。范围 [200.0, 20000.0]，默认 20000.0 (旁通)。
    pub lpf_hz: f32,
    /// 工作模式。
    pub mode: GateMode,
    /// 检波模式。
    pub detector: GateDetector,
}

impl Default for NoiseGateParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl NoiseGateParams {
    /// 引擎缺省参数 —— 缺省值的**唯一**定义（`Default` 与 MCP 契约都取这里）。
    ///
    /// 它同时服务「设备缺参数时回退」与「人声去噪」两条真实音频路径，改动它就是
    /// 改既有音频输出；新插入设备的初始旋钮位置另见 [`Self::INSERT_SEED`]。
    pub const DEFAULT: Self = Self {
        threshold_db: spec::THRESHOLD_DB_DEFAULT,
        range_db: spec::RANGE_DB_DEFAULT,
        ratio: spec::RATIO_DEFAULT,
        attack_s: spec::ATTACK_S_DEFAULT,
        hold_s: spec::HOLD_S_DEFAULT,
        release_s: spec::RELEASE_S_DEFAULT,
        hysteresis_db: spec::HYSTERESIS_DB_DEFAULT,
        hpf_hz: spec::HPF_HZ_DEFAULT,
        lpf_hz: spec::LPF_HZ_DEFAULT,
        mode: GateMode::Gate,
        detector: GateDetector::Peak,
    };

    /// 一键插入门设备时的**插入种子**（T-FIX-2017160）。
    ///
    /// 与 [`Self::DEFAULT`] 分开登记：缺省值要服务回退与人声去噪（改它会改既有音频），
    /// 插入种子只决定新设备插上时的旋钮位置。这组值就是 T-FIX-2017160 之前的契约缺省
    /// （−60 dB / 10:1 / 2 ms / 50 ms / 120 ms），因此插入的可听行为不变。
    pub const INSERT_SEED: Self = Self {
        threshold_db: spec::THRESHOLD_DB_DEFAULT,
        range_db: -60.0,
        ratio: 10.0,
        attack_s: 0.002,
        hold_s: 0.05,
        release_s: 0.12,
        hysteresis_db: spec::HYSTERESIS_DB_DEFAULT,
        hpf_hz: spec::HPF_HZ_DEFAULT,
        lpf_hz: spec::LPF_HZ_DEFAULT,
        mode: GateMode::Gate,
        detector: GateDetector::Peak,
    };

    /// 钳制到合法物理定义域（边界与兜底全部取自 [`spec`]，不重复字面量）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        #[inline]
        fn clamp_or(value: f32, bounds: (f32, f32), fallback: f32) -> f32 {
            crate::math::clamp_or(value, bounds.0, bounds.1, fallback)
        }
        // 侧链滤波：不够「进带」就当作旁通（`hpf <= 下界`、`lpf >= 上界` 均旁通），
        // 与器件的 `key_hpf/key_lpf` 判定口径一致（`> 20.0` 与 process_* 同步）。
        let hpf_hz = if self.hpf_hz.is_finite() && self.hpf_hz > 20.0 {
            clamp_or(self.hpf_hz, (20.0, spec::HPF_HZ.1), spec::HPF_HZ_DEFAULT)
        } else {
            spec::HPF_HZ_DEFAULT
        };
        let lpf_hz = if self.lpf_hz.is_finite() && self.lpf_hz < spec::LPF_HZ.1 {
            clamp_or(self.lpf_hz, spec::LPF_HZ, spec::LPF_HZ_DEFAULT)
        } else {
            spec::LPF_HZ_DEFAULT
        };

        Self {
            threshold_db: clamp_or(
                self.threshold_db,
                spec::THRESHOLD_DB,
                spec::THRESHOLD_DB_DEFAULT,
            ),
            range_db: clamp_or(self.range_db, spec::RANGE_DB, spec::RANGE_DB_DEFAULT),
            ratio: clamp_or(self.ratio, spec::RATIO, spec::RATIO_DEFAULT),
            attack_s: clamp_or(self.attack_s, spec::ATTACK_S, spec::ATTACK_S_DEFAULT),
            hold_s: clamp_or(self.hold_s, spec::HOLD_S, spec::HOLD_S_DEFAULT),
            release_s: clamp_or(self.release_s, spec::RELEASE_S, spec::RELEASE_S_DEFAULT),
            hysteresis_db: clamp_or(
                self.hysteresis_db,
                spec::HYSTERESIS_DB,
                spec::HYSTERESIS_DB_DEFAULT,
            ),
            hpf_hz,
            lpf_hz,
            mode: self.mode,
            detector: self.detector,
        }
    }
}

/// 纯前馈、零分配、带侧链滤波与保持的噪声门/扩展器/闪避器器件。
#[derive(Clone, Debug)]
pub struct NoiseGate {
    params: NoiseGateParams,
    sample_rate: f32,

    key_hpf: [Biquad; 2],
    key_lpf: [Biquad; 2],

    detector_peak: f32,
    detector_ms: f32,

    is_open: bool,
    hold_remaining_samples: u32,

    current_gain_db: f32,
    linear_gain: f32,
    max_reduction_db: f32,
    /// 逐帧衰减 dB 和与计入帧数（平均衰减读数，T-FIX-2020453）。
    reduction_db_sum: f64,
    meter_frames: u64,

    alpha_attack: f32,
    alpha_release: f32,
    alpha_det_peak: f32,
    alpha_det_ms: f32,
    open_thresh_lin: f32,
    open_thresh_pow: f32,
    close_thresh_lin: f32,
    close_thresh_pow: f32,
    range_floor_lin: f32,
    range_floor_pow: f32,
    range_gain_lin: f32,
    hold_samples: u32,
}

#[inline]
fn sanitise_sample_rate(sr: f32) -> f32 {
    if sr.is_finite() && (8000.0..=384000.0).contains(&sr) {
        sr
    } else {
        crate::DEFAULT_SAMPLE_RATE_F32
    }
}

impl NoiseGate {
    /// 构造新实例。
    #[must_use]
    pub fn new(params: NoiseGateParams, sample_rate: f32) -> Self {
        let sanitised_params = params.sanitised();
        let sr = sanitise_sample_rate(sample_rate);
        let initial_gain_db = match sanitised_params.mode {
            GateMode::Ducker => 0.0,
            GateMode::Gate | GateMode::Expander
                if sanitised_params.ratio <= 1.0 || sanitised_params.range_db >= 0.0 =>
            {
                0.0
            }
            GateMode::Gate | GateMode::Expander => sanitised_params.range_db,
        };
        let mut gate = Self {
            params: sanitised_params,
            sample_rate: sr,
            key_hpf: [Biquad::identity(), Biquad::identity()],
            key_lpf: [Biquad::identity(), Biquad::identity()],
            detector_peak: 0.0,
            detector_ms: 0.0,
            is_open: false,
            hold_remaining_samples: 0,
            current_gain_db: initial_gain_db,
            linear_gain: db_to_gain(initial_gain_db),
            max_reduction_db: 0.0,
            reduction_db_sum: 0.0,
            meter_frames: 0,
            alpha_attack: 0.0,
            alpha_release: 0.0,
            alpha_det_peak: 0.0,
            alpha_det_ms: 0.0,
            open_thresh_lin: 0.0,
            open_thresh_pow: 0.0,
            close_thresh_lin: 0.0,
            close_thresh_pow: 0.0,
            range_floor_lin: 0.0,
            range_floor_pow: 0.0,
            range_gain_lin: db_to_gain(sanitised_params.range_db),
            hold_samples: 0,
        };
        gate.update_filter_coefficients();
        gate.update_ballistics_coefficients();
        gate
    }

    /// 清空运行状态，保留配置。
    pub fn reset(&mut self) {
        self.key_hpf[0].clear_state();
        self.key_hpf[1].clear_state();
        self.key_lpf[0].clear_state();
        self.key_lpf[1].clear_state();
        self.detector_peak = 0.0;
        self.detector_ms = 0.0;
        self.is_open = false;
        self.hold_remaining_samples = 0;
        self.current_gain_db = match self.params.mode {
            GateMode::Ducker => 0.0,
            GateMode::Gate | GateMode::Expander
                if self.params.ratio <= 1.0 || self.params.range_db >= 0.0 =>
            {
                0.0
            }
            GateMode::Gate | GateMode::Expander => self.params.range_db,
        };
        self.linear_gain = db_to_gain(self.current_gain_db);
        self.max_reduction_db = 0.0;
        self.reduction_db_sum = 0.0;
        self.meter_frames = 0;
    }

    /// 更新参数（未变化时直接返回；只重算受影响字段，免掉每次 `set_params` 的 4× `expf` + 4× `powf`）。
    pub fn set_params(&mut self, params: NoiseGateParams) {
        let next = params.sanitised();
        if next == self.params {
            return;
        }
        let prev = self.params;
        self.params = next;
        if next.hpf_hz != prev.hpf_hz || next.lpf_hz != prev.lpf_hz {
            self.update_filter_coefficients();
        }
        let sr = self.sample_rate;
        let dt = 1.0 / sr;
        if next.attack_s != prev.attack_s {
            self.alpha_attack =
                (1.0 - libm::expf(-dt / next.attack_s.max(0.00005))).clamp(0.0001, 1.0);
        }
        if next.release_s != prev.release_s {
            self.alpha_release =
                (1.0 - libm::expf(-dt / next.release_s.max(0.0005))).clamp(0.00001, 1.0);
        }
        if next.threshold_db != prev.threshold_db {
            self.open_thresh_lin = db_to_gain(next.threshold_db);
            self.open_thresh_pow = self.open_thresh_lin * self.open_thresh_lin;
        }
        if next.threshold_db != prev.threshold_db || next.hysteresis_db != prev.hysteresis_db {
            self.close_thresh_lin = db_to_gain(next.threshold_db - next.hysteresis_db);
            self.close_thresh_pow = self.close_thresh_lin * self.close_thresh_lin;
        }
        if next.range_db != prev.range_db {
            self.range_gain_lin = db_to_gain(next.range_db);
        }
        if next.threshold_db != prev.threshold_db
            || next.range_db != prev.range_db
            || next.ratio != prev.ratio
        {
            if next.ratio > 1.0 {
                let floor_db = next.threshold_db + next.range_db / (next.ratio - 1.0);
                let floor_lin = db_to_gain(floor_db) * 0.999;
                self.range_floor_lin = floor_lin;
                self.range_floor_pow = floor_lin * floor_lin;
            } else {
                self.range_floor_lin = 0.0;
                self.range_floor_pow = 0.0;
            }
        }
        if next.hold_s != prev.hold_s {
            self.hold_samples = libm::roundf(next.hold_s * sr).max(0.0) as u32;
        }
    }

    /// 更新采样率。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sanitise_sample_rate(sample_rate);
        if (sr - self.sample_rate).abs() > 0.001 {
            self.sample_rate = sr;
            self.update_filter_coefficients();
            self.update_ballistics_coefficients();
        }
    }

    /// 获取当前有效参数。
    #[must_use]
    pub const fn params(&self) -> &NoiseGateParams {
        &self.params
    }

    /// 当前施加在信号上的线性乘子增益 [0.0, 1.0]。
    #[must_use]
    pub const fn current_gain(&self) -> f32 {
        self.linear_gain
    }

    /// 当前增益 (dB，非正数)。
    #[must_use]
    pub const fn current_gain_db(&self) -> f32 {
        self.current_gain_db
    }

    /// 当前衰减量 (dB，非负数，供增益衰减表使用)。
    #[must_use]
    pub fn reduction_db(&self) -> f32 {
        (-self.current_gain_db).max(0.0)
    }

    /// 全程最大衰减量 (dB，非负数，供离线/实时动态表头读数使用) [P1-7]。
    #[must_use]
    pub const fn max_reduction_db(&self) -> f32 {
        self.max_reduction_db
    }

    /// 平均衰减量 (dB，非负数)：逐帧衰减 dB 的算术均值；
    /// 未处理过帧时 `None`。
    #[must_use]
    pub fn mean_reduction_db(&self) -> Option<f32> {
        if self.meter_frames == 0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        Some((self.reduction_db_sum / self.meter_frames as f64) as f32)
    }

    /// 当前门是否处于开启态。
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.is_open
    }

    fn update_ballistics_coefficients(&mut self) {
        let sr = self.sample_rate;
        let dt = 1.0 / sr;
        self.alpha_attack =
            (1.0 - libm::expf(-dt / self.params.attack_s.max(0.00005))).clamp(0.0001, 1.0);
        self.alpha_release =
            (1.0 - libm::expf(-dt / self.params.release_s.max(0.0005))).clamp(0.00001, 1.0);
        self.alpha_det_peak = (1.0 - libm::expf(-1.0 / (sr * 0.005))).clamp(0.0001, 1.0);
        self.alpha_det_ms = (1.0 - libm::expf(-dt / 0.010)).clamp(0.0001, 1.0);
        self.open_thresh_lin = db_to_gain(self.params.threshold_db);
        self.open_thresh_pow = self.open_thresh_lin * self.open_thresh_lin;
        self.close_thresh_lin = db_to_gain(self.params.threshold_db - self.params.hysteresis_db);
        self.close_thresh_pow = self.close_thresh_lin * self.close_thresh_lin;
        self.range_gain_lin = db_to_gain(self.params.range_db);
        if self.params.ratio > 1.0 {
            let floor_db =
                self.params.threshold_db + self.params.range_db / (self.params.ratio - 1.0);
            let floor_lin = db_to_gain(floor_db) * 0.999;
            self.range_floor_lin = floor_lin;
            self.range_floor_pow = floor_lin * floor_lin;
        } else {
            self.range_floor_lin = 0.0;
            self.range_floor_pow = 0.0;
        }
        self.hold_samples = libm::roundf(self.params.hold_s * sr).max(0.0) as u32;
    }

    fn update_filter_coefficients(&mut self) {
        let sr = self.sample_rate;
        let q = core::f32::consts::FRAC_1_SQRT_2; // Butterworth Q = 0.7071

        if self.params.hpf_hz > 20.0 {
            for hpf in &mut self.key_hpf {
                hpf.highpass(sr, self.params.hpf_hz, q);
            }
        } else {
            for hpf in &mut self.key_hpf {
                *hpf = Biquad::identity();
            }
        }

        if self.params.lpf_hz < 20000.0 {
            for lpf in &mut self.key_lpf {
                lpf.lowpass(sr, self.params.lpf_hz, q);
            }
        } else {
            for lpf in &mut self.key_lpf {
                *lpf = Biquad::identity();
            }
        }
    }

    /// Gate/Expander 的 ratio ≤ 1 或 range ≥ 0 是真正直通，不得从上一状态缓启动。
    #[inline]
    fn is_straight_through(&self) -> bool {
        !matches!(self.params.mode, GateMode::Ducker)
            && (self.params.ratio <= 1.0 || self.params.range_db >= 0.0)
    }

    #[inline]
    fn reset_transparent_state(&mut self) {
        self.current_gain_db = 0.0;
        self.linear_gain = 1.0;
        self.is_open = false;
        self.hold_remaining_samples = 0;
    }

    /// 核心逐样本推进：计算给定立体声键信号驱动下的增益。
    #[inline]
    pub fn process_gain_with_key(&mut self, key_left: f32, key_right: f32) -> f32 {
        if self.is_straight_through() {
            self.reset_transparent_state();
            return 1.0;
        }
        let mut kl = finite_or_zero(key_left);
        let mut kr = finite_or_zero(key_right);

        if self.params.hpf_hz > 20.0 {
            kl = self.key_hpf[0].process_sample(kl);
            kr = self.key_hpf[1].process_sample(kr);
        }
        if self.params.lpf_hz < 20000.0 {
            kl = self.key_lpf[0].process_sample(kl);
            kr = self.key_lpf[1].process_sample(kr);
        }

        kl = finite_or_zero(kl);
        kr = finite_or_zero(kr);

        let (above_open, above_close, det_val, is_rms) = match self.params.detector {
            GateDetector::Peak => {
                let peak_in = kl.abs().max(kr.abs());
                if peak_in >= self.detector_peak {
                    self.detector_peak = peak_in;
                } else {
                    let next_peak =
                        self.detector_peak + self.alpha_det_peak * (peak_in - self.detector_peak);
                    self.detector_peak = if next_peak < f32::MIN_POSITIVE {
                        0.0
                    } else {
                        next_peak
                    };
                }
                let peak = self.detector_peak.max(1e-6);
                (
                    peak >= self.open_thresh_lin,
                    peak >= self.close_thresh_lin,
                    peak,
                    false,
                )
            }
            GateDetector::Rms => {
                let ms_in = (kl * kl).max(kr * kr);
                let next_ms = self.detector_ms + self.alpha_det_ms * (ms_in - self.detector_ms);
                self.detector_ms = if next_ms < f32::MIN_POSITIVE {
                    0.0
                } else {
                    next_ms
                };
                let ms = self.detector_ms.max(1e-12);
                (
                    ms >= self.open_thresh_pow,
                    ms >= self.close_thresh_pow,
                    ms,
                    true,
                )
            }
        };
        /// `10 * log10(2)`，功率比转 dB（`10 * log10(p) == 3.0103 * log2(p)`）。
        const DB_PER_POWER_OCTAVE: f32 = 3.010_3;
        let level_db = || {
            if is_rms {
                DB_PER_POWER_OCTAVE * libm::log2f(det_val)
            } else {
                gain_to_db(det_val)
            }
        };

        let target_gain_db = match self.params.mode {
            GateMode::Gate => {
                if self.params.ratio <= 1.0 {
                    0.0
                } else if above_open {
                    self.is_open = true;
                    self.hold_remaining_samples = self.hold_samples;
                    0.0
                } else if self.is_open {
                    if above_close || self.hold_remaining_samples > 0 {
                        if self.hold_remaining_samples > 0 {
                            self.hold_remaining_samples -= 1;
                        }
                        0.0
                    } else {
                        self.is_open = false;
                        if (is_rms && det_val <= self.range_floor_pow)
                            || (!is_rms && det_val <= self.range_floor_lin)
                        {
                            self.params.range_db
                        } else {
                            let diff = level_db() - self.params.threshold_db;
                            (diff * (self.params.ratio - 1.0)).clamp(self.params.range_db, 0.0)
                        }
                    }
                } else if (is_rms && det_val <= self.range_floor_pow)
                    || (!is_rms && det_val <= self.range_floor_lin)
                {
                    self.params.range_db
                } else {
                    let diff = level_db() - self.params.threshold_db;
                    let slope_att = diff * (self.params.ratio - 1.0);
                    slope_att.clamp(self.params.range_db, 0.0)
                }
            }
            GateMode::Expander => {
                // 与 Gate/Ducker 一样遵守 close 阈值：已开门后只要电平还在 threshold-hysteresis
                // 之上就保持 0 dB，避免缓慢穿越阈值时在 0 与衰减之间来回抖。
                if above_open || (self.is_open && above_close) {
                    self.is_open = true;
                    self.hold_remaining_samples = self.hold_samples;
                    0.0
                } else if self.hold_remaining_samples > 0 {
                    self.hold_remaining_samples -= 1;
                    0.0
                } else {
                    self.is_open = false;
                    if (is_rms && det_val <= self.range_floor_pow)
                        || (!is_rms && det_val <= self.range_floor_lin)
                    {
                        self.params.range_db
                    } else {
                        let diff = level_db() - self.params.threshold_db;
                        let att = diff * (self.params.ratio - 1.0);
                        att.clamp(self.params.range_db, 0.0)
                    }
                }
            }
            GateMode::Ducker => {
                let duck_scale = 1.0 - 1.0 / self.params.ratio.max(1.0);
                let duck_db = self.params.range_db * duck_scale;
                if above_open {
                    self.is_open = true; // "激活闪避"
                    self.hold_remaining_samples = self.hold_samples;
                    duck_db
                } else if self.is_open {
                    if above_close || self.hold_remaining_samples > 0 {
                        if self.hold_remaining_samples > 0 {
                            self.hold_remaining_samples -= 1;
                        }
                        duck_db
                    } else {
                        self.is_open = false;
                        0.0
                    }
                } else {
                    0.0
                }
            }
        };

        let alpha = match self.params.mode {
            GateMode::Ducker => {
                if target_gain_db < self.current_gain_db {
                    self.alpha_attack
                } else {
                    self.alpha_release
                }
            }
            GateMode::Gate | GateMode::Expander => {
                if target_gain_db > self.current_gain_db {
                    self.alpha_attack
                } else {
                    self.alpha_release
                }
            }
        };
        let prev_gain_db = self.current_gain_db;
        let delta = target_gain_db - prev_gain_db;
        self.current_gain_db = if delta.abs() < 1e-4 {
            target_gain_db
        } else {
            (prev_gain_db + alpha * delta).clamp(self.params.range_db, 0.0)
        };
        if self.current_gain_db.to_bits() != prev_gain_db.to_bits() {
            self.linear_gain = if self.current_gain_db == 0.0 {
                1.0
            } else if self.current_gain_db == self.params.range_db {
                self.range_gain_lin
            } else {
                db_to_gain(self.current_gain_db)
            };
        }
        let reduction = (-self.current_gain_db).max(0.0);
        if reduction > self.max_reduction_db {
            self.max_reduction_db = reduction;
        }
        self.reduction_db_sum += f64::from(reduction);
        self.meter_frames = self.meter_frames.saturating_add(1);
        self.linear_gain
    }

    /// 推进自检波，返回当前帧的增益。
    #[inline]
    pub fn process_gain(&mut self, left: f32, right: f32) -> f32 {
        self.process_gain_with_key(left, right)
    }

    /// 零字节静音静止态检查：检波器、侧链滤波器、保持计数均已归零且当前增益已收敛到静音目标。
    #[inline]
    fn is_idle_silent(&self) -> bool {
        if self.detector_peak != 0.0
            || self.detector_ms != 0.0
            || self.is_open
            || self.hold_remaining_samples != 0
            || !self.key_hpf[0].is_state_zero()
            || !self.key_hpf[1].is_state_zero()
            || !self.key_lpf[0].is_state_zero()
            || !self.key_lpf[1].is_state_zero()
        {
            return false;
        }
        // `20 * log10(1e-6) == 10 * log10(1e-12) == -120.0`（常数，免每静音块调 `log10f`）。
        const SILENT_LEVEL_DB: f32 = -120.0;
        let (above_open, level_db) = match self.params.detector {
            GateDetector::Peak => (1e-6_f32 >= self.open_thresh_lin, SILENT_LEVEL_DB),
            GateDetector::Rms => (1e-12_f32 >= self.open_thresh_pow, SILENT_LEVEL_DB),
        };
        if above_open {
            return false;
        }
        let target_gain_db = match self.params.mode {
            GateMode::Ducker => 0.0,
            GateMode::Gate => {
                if self.params.ratio > 1.0 {
                    ((level_db - self.params.threshold_db) * (self.params.ratio - 1.0))
                        .clamp(self.params.range_db, 0.0)
                } else {
                    0.0
                }
            }
            GateMode::Expander => ((level_db - self.params.threshold_db)
                * (self.params.ratio - 1.0))
                .clamp(self.params.range_db, 0.0),
        };
        self.current_gain_db.to_bits() == target_gain_db.to_bits()
    }

    #[inline(always)]
    fn process_stereo_spec<const FILTERED: bool, const IS_RMS: bool, const MODE: u8>(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let use_hpf = FILTERED && self.params.hpf_hz > 20.0;
        let use_lpf = FILTERED && self.params.lpf_hz < 20000.0;
        let alpha_det_peak = self.alpha_det_peak;
        let alpha_det_ms = self.alpha_det_ms;
        let open_thresh_lin = self.open_thresh_lin;
        let close_thresh_lin = self.close_thresh_lin;
        let open_thresh_pow = self.open_thresh_pow;
        let close_thresh_pow = self.close_thresh_pow;
        let range_floor_lin = self.range_floor_lin;
        let range_floor_pow = self.range_floor_pow;
        let range_db = self.params.range_db;
        let range_gain_lin = self.range_gain_lin;
        let threshold_db = self.params.threshold_db;
        let ratio = self.params.ratio;
        let ratio_minus_one = ratio - 1.0;
        let alpha_attack = self.alpha_attack;
        let alpha_release = self.alpha_release;
        let hold_samples = self.hold_samples;

        let mut detector_peak = self.detector_peak;
        let mut detector_ms = self.detector_ms;
        let mut is_open = self.is_open;
        let mut hold_remaining_samples = self.hold_remaining_samples;
        let mut current_gain_db = self.current_gain_db;
        let mut linear_gain = self.linear_gain;
        let mut min_gain_db = current_gain_db;
        let mut reduction_db_sum = self.reduction_db_sum;
        let mut meter_frames = self.meter_frames;

        for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
            let in_l = finite_or_zero(*l_slot);
            let in_r = finite_or_zero(*r_slot);
            let (kl, kr) = if FILTERED {
                let mut kl = in_l;
                let mut kr = in_r;
                if use_hpf {
                    kl = self.key_hpf[0].process_sample(kl);
                    kr = self.key_hpf[1].process_sample(kr);
                }
                if use_lpf {
                    kl = self.key_lpf[0].process_sample(kl);
                    kr = self.key_lpf[1].process_sample(kr);
                }
                (finite_or_zero(kl), finite_or_zero(kr))
            } else {
                (in_l, in_r)
            };

            let (above_open, above_close, det_val) = if !IS_RMS {
                let peak_in = kl.abs().max(kr.abs());
                if peak_in >= detector_peak {
                    detector_peak = peak_in;
                } else {
                    let next_peak = detector_peak + alpha_det_peak * (peak_in - detector_peak);
                    detector_peak = if next_peak < f32::MIN_POSITIVE {
                        0.0
                    } else {
                        next_peak
                    };
                }
                let peak = detector_peak.max(1e-6);
                (peak >= open_thresh_lin, peak >= close_thresh_lin, peak)
            } else {
                let ms_in = (kl * kl).max(kr * kr);
                let next_ms = detector_ms + alpha_det_ms * (ms_in - detector_ms);
                detector_ms = if next_ms < f32::MIN_POSITIVE {
                    0.0
                } else {
                    next_ms
                };
                let ms = detector_ms.max(1e-12);
                (ms >= open_thresh_pow, ms >= close_thresh_pow, ms)
            };

            let target_gain_db = if MODE == 0 {
                // GateMode::Gate
                if ratio <= 1.0 {
                    0.0
                } else if above_open {
                    is_open = true;
                    hold_remaining_samples = hold_samples;
                    0.0
                } else if is_open {
                    if above_close || hold_remaining_samples > 0 {
                        hold_remaining_samples = hold_remaining_samples.saturating_sub(1);
                        0.0
                    } else {
                        is_open = false;
                        if (IS_RMS && det_val <= range_floor_pow)
                            || (!IS_RMS && det_val <= range_floor_lin)
                        {
                            range_db
                        } else {
                            const DB_PER_POWER_OCTAVE: f32 = 3.010_3;
                            let level_db = if IS_RMS {
                                DB_PER_POWER_OCTAVE * libm::log2f(det_val)
                            } else {
                                gain_to_db(det_val)
                            };
                            ((level_db - threshold_db) * ratio_minus_one).clamp(range_db, 0.0)
                        }
                    }
                } else if (IS_RMS && det_val <= range_floor_pow)
                    || (!IS_RMS && det_val <= range_floor_lin)
                {
                    range_db
                } else {
                    const DB_PER_POWER_OCTAVE: f32 = 3.010_3;
                    let level_db = if IS_RMS {
                        DB_PER_POWER_OCTAVE * libm::log2f(det_val)
                    } else {
                        gain_to_db(det_val)
                    };
                    ((level_db - threshold_db) * ratio_minus_one).clamp(range_db, 0.0)
                }
            } else if MODE == 1 {
                // GateMode::Expander
                if above_open {
                    is_open = true;
                    hold_remaining_samples = hold_samples;
                    0.0
                } else if hold_remaining_samples > 0 {
                    hold_remaining_samples -= 1;
                    0.0
                } else {
                    is_open = false;
                    if (IS_RMS && det_val <= range_floor_pow)
                        || (!IS_RMS && det_val <= range_floor_lin)
                    {
                        range_db
                    } else {
                        const DB_PER_POWER_OCTAVE: f32 = 3.010_3;
                        let level_db = if IS_RMS {
                            DB_PER_POWER_OCTAVE * libm::log2f(det_val)
                        } else {
                            gain_to_db(det_val)
                        };
                        ((level_db - threshold_db) * ratio_minus_one).clamp(range_db, 0.0)
                    }
                }
            } else {
                // GateMode::Ducker
                let duck_scale = 1.0 - 1.0 / ratio.max(1.0);
                let duck_db = range_db * duck_scale;
                if above_open {
                    is_open = true;
                    hold_remaining_samples = hold_samples;
                    duck_db
                } else if is_open {
                    if above_close || hold_remaining_samples > 0 {
                        hold_remaining_samples = hold_remaining_samples.saturating_sub(1);
                        duck_db
                    } else {
                        is_open = false;
                        0.0
                    }
                } else {
                    0.0
                }
            };

            let alpha = if MODE == 2 {
                if target_gain_db < current_gain_db {
                    alpha_attack
                } else {
                    alpha_release
                }
            } else if target_gain_db > current_gain_db {
                alpha_attack
            } else {
                alpha_release
            };
            let prev_gain_db = current_gain_db;
            let delta = target_gain_db - prev_gain_db;
            current_gain_db = if delta.abs() < 1e-4 {
                target_gain_db
            } else {
                (prev_gain_db + alpha * delta).clamp(range_db, 0.0)
            };
            if current_gain_db.to_bits() != prev_gain_db.to_bits() {
                linear_gain = if current_gain_db == 0.0 {
                    1.0
                } else if current_gain_db == range_db {
                    range_gain_lin
                } else {
                    db_to_gain(current_gain_db)
                };
            }
            if current_gain_db < min_gain_db {
                min_gain_db = current_gain_db;
            }
            reduction_db_sum += f64::from((-current_gain_db).max(0.0));
            meter_frames = meter_frames.saturating_add(1);
            *l_slot = in_l * linear_gain;
            *r_slot = in_r * linear_gain;
        }

        self.detector_peak = detector_peak;
        self.detector_ms = detector_ms;
        self.is_open = is_open;
        self.hold_remaining_samples = hold_remaining_samples;
        self.current_gain_db = current_gain_db;
        self.linear_gain = linear_gain;
        self.reduction_db_sum = reduction_db_sum;
        self.meter_frames = meter_frames;
        let block_max_reduction = (-min_gain_db).max(0.0);
        if block_max_reduction > self.max_reduction_db {
            self.max_reduction_db = block_max_reduction;
        }
    }

    /// 原地处理立体声块。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        let frames = left.len().min(right.len());
        let left = &mut left[..frames];
        let right = &mut right[..frames];
        if self.is_straight_through() {
            self.reset_transparent_state();
            return frames;
        }
        if self.is_idle_silent()
            && left.iter().all(|&s| s.to_bits() == 0)
            && right.iter().all(|&s| s.to_bits() == 0)
        {
            return frames;
        }
        let filtered = self.params.hpf_hz > 20.0 || self.params.lpf_hz < 20000.0;
        match (filtered, self.params.detector, self.params.mode) {
            (false, GateDetector::Peak, GateMode::Gate) => {
                self.process_stereo_spec::<false, false, 0>(left, right);
            }
            (false, GateDetector::Peak, GateMode::Expander) => {
                self.process_stereo_spec::<false, false, 1>(left, right);
            }
            (false, GateDetector::Peak, GateMode::Ducker) => {
                self.process_stereo_spec::<false, false, 2>(left, right);
            }
            (false, GateDetector::Rms, GateMode::Gate) => {
                self.process_stereo_spec::<false, true, 0>(left, right);
            }
            (false, GateDetector::Rms, GateMode::Expander) => {
                self.process_stereo_spec::<false, true, 1>(left, right);
            }
            (false, GateDetector::Rms, GateMode::Ducker) => {
                self.process_stereo_spec::<false, true, 2>(left, right);
            }
            (true, GateDetector::Peak, GateMode::Gate) => {
                self.process_stereo_spec::<true, false, 0>(left, right);
            }
            (true, GateDetector::Peak, GateMode::Expander) => {
                self.process_stereo_spec::<true, false, 1>(left, right);
            }
            (true, GateDetector::Peak, GateMode::Ducker) => {
                self.process_stereo_spec::<true, false, 2>(left, right);
            }
            (true, GateDetector::Rms, GateMode::Gate) => {
                self.process_stereo_spec::<true, true, 0>(left, right);
            }
            (true, GateDetector::Rms, GateMode::Expander) => {
                self.process_stereo_spec::<true, true, 1>(left, right);
            }
            (true, GateDetector::Rms, GateMode::Ducker) => {
                self.process_stereo_spec::<true, true, 2>(left, right);
            }
        }
        frames
    }

    /// 原地带键处理立体声块。
    pub fn process_stereo_with_key(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        key_l: &[f32],
        key_r: &[f32],
    ) -> usize {
        let frames = left
            .len()
            .min(right.len())
            .min(key_l.len())
            .min(key_r.len());
        for i in 0..frames {
            let gain = self.process_gain_with_key(key_l[i], key_r[i]);
            left[i] = finite_or_zero(left[i] * gain);
            right[i] = finite_or_zero(right[i] * gain);
        }
        frames
    }

    /// 原地处理单声道。
    pub fn process_mono(&mut self, samples: &mut [f32]) -> usize {
        let frames = samples.len();
        if self.is_idle_silent() && samples.iter().all(|&s| s.to_bits() == 0) {
            return frames;
        }
        for sample in samples.iter_mut() {
            let gain = self.process_gain(*sample, *sample);
            *sample = finite_or_zero(*sample * gain);
        }
        frames
    }

    /// 原地带键处理单声道。
    pub fn process_mono_with_key(&mut self, samples: &mut [f32], key: &[f32]) -> usize {
        let frames = samples.len().min(key.len());
        for i in 0..frames {
            let gain = self.process_gain_with_key(key[i], key[i]);
            samples[i] = finite_or_zero(samples[i] * gain);
        }
        frames
    }
}

#[cfg(test)]
mod expander_ratio_one_tests {
    use super::{GateMode, NoiseGate, NoiseGateParams};

    #[test]
    fn expander_ratio_one_is_transparent_from_new_and_set_params() {
        let sr = 48_000.0_f32;
        let params = NoiseGateParams {
            mode: GateMode::Expander,
            threshold_db: -20.0,
            range_db: -80.0,
            ratio: 1.0,
            attack_s: 0.001,
            hold_s: 0.0,
            release_s: 0.010,
            ..NoiseGateParams::DEFAULT
        };
        let mut from_new = NoiseGate::new(params, sr);
        let mut from_set = NoiseGate::new(
            NoiseGateParams {
                ratio: 4.0,
                ..params
            },
            sr,
        );
        from_set.set_params(params);

        let n = 2048usize;
        let mut l1 = vec![0.02_f32; n]; // 约 -34 dBFS，低于 -20 dBFS 阈值
        let mut r1 = l1.clone();
        let mut l2 = l1.clone();
        let mut r2 = r1.clone();
        from_new.process_stereo(&mut l1, &mut r1);
        from_set.process_stereo(&mut l2, &mut r2);

        assert!(
            (from_new.current_gain() - 1.0).abs() < 1e-3,
            "Expander ratio=1.0 经 new() 构造应保持 0 dB 透明直通，实际增益 {}",
            from_new.current_gain()
        );
        assert!(
            (from_set.current_gain() - 1.0).abs() < 1e-3,
            "Expander ratio=1.0 经 set_params() 切换应保持 0 dB 透明直通，实际增益 {}",
            from_set.current_gain()
        );
    }

    #[test]
    fn gate_and_ducker_ratio_affect_attenuation() {
        let sr = 48_000.0_f32;
        let run = |mode: GateMode, ratio: f32, level: f32| -> f32 {
            let mut g = NoiseGate::new(
                NoiseGateParams {
                    mode,
                    threshold_db: -20.0,
                    range_db: -40.0,
                    ratio,
                    attack_s: 0.001,
                    hold_s: 0.0,
                    release_s: 0.005,
                    ..NoiseGateParams::DEFAULT
                },
                sr,
            );
            let mut l = vec![level; 4096];
            let mut r = l.clone();
            g.process_stereo(&mut l, &mut r);
            g.current_gain()
        };

        // Gate on quiet signal (~-34 dBFS < -20 dBFS threshold)
        let g1 = run(GateMode::Gate, 1.0, 0.02);
        let g2 = run(GateMode::Gate, 2.0, 0.02);
        let g100 = run(GateMode::Gate, 100.0, 0.02);
        assert!(g1 > 0.99, "Gate ratio=1 must not attenuate: {g1}");
        assert!(
            g2 < g1 && g100 < g2,
            "Gate ratio must scale attenuation: g1={g1} g2={g2} g100={g100}"
        );

        // Ducker on loud signal (~-6 dBFS > -20 dBFS threshold)
        let d1 = run(GateMode::Ducker, 1.0, 0.5);
        let d2 = run(GateMode::Ducker, 2.0, 0.5);
        let d100 = run(GateMode::Ducker, 100.0, 0.5);
        assert!(d1 > 0.99, "Ducker ratio=1 must not attenuate: {d1}");
        assert!(
            d2 < d1 && d100 < d2,
            "Ducker ratio must scale attenuation: d1={d1} d2={d2} d100={d100}"
        );
    }
}

#[cfg(test)]
mod straight_through_tests {
    use super::{GateMode, NoiseGate, NoiseGateParams};

    #[test]
    fn ratio_one_and_zero_range_never_ramp_from_previous_gain() {
        let sr = 48_000.0_f32;
        for (mode, ratio, range_db) in [
            (GateMode::Gate, 1.0_f32, -80.0_f32),
            (GateMode::Expander, 1.0, -80.0),
            (GateMode::Gate, 4.0, 0.0),
            (GateMode::Expander, 4.0, 0.0),
        ] {
            let mut gate = NoiseGate::new(
                NoiseGateParams {
                    mode,
                    threshold_db: -20.0,
                    range_db,
                    ratio,
                    attack_s: 0.001,
                    release_s: 0.010,
                    ..NoiseGateParams::DEFAULT
                },
                sr,
            );
            let src = vec![0.02_f32; 512];
            let mut l = src.clone();
            let mut r = src.clone();
            gate.process_stereo(&mut l, &mut r);
            let max_diff = l
                .iter()
                .zip(&src)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(
                max_diff < 1e-6,
                "mode={mode:?} ratio={ratio} range={range_db} 直通不得改首块: max_diff={max_diff}"
            );
        }
    }
}

#[cfg(test)]
mod expander_hysteresis_tests {
    use super::{GateMode, NoiseGate, NoiseGateParams};

    #[test]
    fn expander_stays_open_between_close_and_open_thresholds() {
        let mut gate = NoiseGate::new(
            NoiseGateParams {
                mode: GateMode::Expander,
                threshold_db: -20.0,
                range_db: -60.0,
                ratio: 2.0,
                attack_s: 0.001,
                release_s: 0.010,
                hysteresis_db: 12.0,
                ..NoiseGateParams::DEFAULT
            },
            48_000.0,
        );
        // 先跨过开门阈值（0.2 ≈ -14 dBFS）
        for _ in 0..256 {
            let _ = gate.process_gain_with_key(0.2, 0.2);
        }
        // 落在 -20 与 -32 dBFS 之间（0.08 ≈ -21.9 dBFS），应靠迟滞保持直通
        let mut gain = 1.0_f32;
        for _ in 0..48_000 {
            gain = gate.process_gain_with_key(0.08, 0.08);
        }
        assert!(
            gain > 0.99,
            "Expander 迟滞区间内应保持直通，实际增益 {gain}"
        );
    }
}
