//! 原生**模态共振器核心**（T-FIX-317，第一期）。

use crate::math::flush_denormal;
use core::f32::consts::PI;

/// 每共振器的分音上限（RipplerX 同款；本模块固定，不随参数改变）。
pub const MAX_MODES: usize = 64;

/// 双共振器耦合强度上限（环路增益 `k²·|R₁||R₂|` 必须远小于 1）。
pub const COUPLING_MAX: f32 = 0.2;
/// 第二共振器音高比下界（0.25 = 低两个八度）。
pub const COUPLING_RATIO_MIN: f32 = 0.25;
/// 第二共振器音高比上界（4 = 高两个八度）。
pub const COUPLING_RATIO_MAX: f32 = 4.0;

/// 板模型的增益补偿参考阻尼比（MechanOdd "Plate"）。
const ZETA_REF_PLATE: f32 = 0.01;
/// 膜模型的增益补偿参考阻尼比（MechanOdd "Membrane"）。
const ZETA_REF_MEMBRANE: f32 = 0.02;

/// 一节 RBJ 带通双二阶（转置直接 II 型；系数已按 `a0` 归一化）。
#[derive(Debug, Clone, Copy, PartialEq)]
struct ModalBiquad {
    b0: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl ModalBiquad {
    /// RBJ 恒 0 dB 峰值带通：`alpha = sin(w0)/(2Q) = sin(w0)·ζ`（因 `Q=1/(2ζ)`）。
    fn bandpass(sample_rate: f32, freq: f32, zeta: f32) -> Self {
        let sr = crate::math::sanitise_sample_rate(sample_rate);
        let f = freq.clamp(1.0, sr * 0.495);
        let w0 = core::f32::consts::TAU * (f / sr);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin * zeta.max(MIN_ZETA);
        let inv = 1.0 / (1.0 + alpha);
        Self {
            b0: alpha * inv,
            b2: -alpha * inv,
            a1: -2.0 * cos * inv,
            a2: (1.0 - alpha) * inv,
        }
    }
}

/// 阻尼比下界（防 `alpha` 归零 / 递推无阻尼）。
const MIN_ZETA: f32 = 1.0e-6;

/// 四种模态模型（本期的定案范围，不降级、不替换）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalModel {
    /// 弦：谐波列 + 刚度非谐性。
    String,
    /// 梁：`n` 律与弦-梁连续变形（mix=1 即 `n²`）。
    Beam,
    /// 膜：二维平方根律。
    Membrane,
    /// 板：二维平方律。
    Plate,
}

/// 弦的模态比：`k·sqrt(1+B·k²)`。
pub fn string_ratio(k: u32, stiffness: f32) -> f32 {
    let k = k.max(1) as f32;
    k * libm::sqrtf(1.0 + stiffness.max(0.0) * k * k)
}

/// 梁的模态比：`n·sqrt((1-b) + b·n²)`。
pub fn beam_ratio(n: u32, mix: f32) -> f32 {
    let n = n.max(1) as f32;
    let b = mix.clamp(0.0, 1.0);
    n * libm::sqrtf((1.0 - b) + b * n * n)
}

/// 归一化分母：`sqrt(1 + 1/a²)`，使 `(1,1)` 模态恰为 `f₀`。
fn membrane_norm(a: f32) -> f32 {
    let a = a.max(0.01);
    libm::sqrtf(1.0 + 1.0 / (a * a))
}

/// 膜的模态比：`sqrt(m²+(n/a)²)/sqrt(1+1/a²)`。
pub fn membrane_ratio(m: u32, n: u32, aspect: f32) -> f32 {
    let m = m.max(1) as f32;
    let n = n.max(1) as f32;
    let a = aspect.max(0.01);
    libm::sqrtf(m * m + (n / a) * (n / a)) / membrane_norm(a)
}

/// 归一化分母：`1 + 1/a²`，使 `(1,1)` 模态恰为 `f₀`。
fn plate_norm(a: f32) -> f32 {
    let a = a.max(0.01);
    1.0 + 1.0 / (a * a)
}

/// 板的模态比：`(m²+(n/a)²)/(1+1/a²)`。
pub fn plate_ratio(m: u32, n: u32, aspect: f32) -> f32 {
    let m = m.max(1) as f32;
    let n = n.max(1) as f32;
    let a = aspect.max(0.01);
    (m * m + (n / a) * (n / a)) / plate_norm(a)
}

/// 第 `index` 个分音的模态比（0-based；`params` 决定模型与形状）。
pub fn modal_ratio(index: usize, model: ModalModel, params: &ModalParams) -> f32 {
    let k = (index + 1) as u32;
    match model {
        ModalModel::String => string_ratio(k, params.stiffness) / string_ratio(1, params.stiffness),
        ModalModel::Beam => beam_ratio(k, params.mix),
        ModalModel::Membrane => {
            let (m, n) = two_d_index(index);
            membrane_ratio(m, n, params.aspect)
        }
        ModalModel::Plate => {
            let (m, n) = two_d_index(index);
            plate_ratio(m, n, params.aspect)
        }
    }
}

/// 二维模态枚举：先固定 `m=1,2,…`，再让 `n=1..=m`，保证 `(1,1)` 在 index 0。
fn two_d_index(index: usize) -> (u32, u32) {
    let mut remainder = index;
    let mut m = 1_usize;
    loop {
        let row = m; // n = 1..=m，共 m 条
        if remainder < row {
            return (m as u32, (remainder + 1) as u32);
        }
        remainder -= row;
        m += 1;
    }
}

/// 阻尼斜坡：`ζ(k) = ζ₀ + ζ₁·(ratio-1)`（MechanOdd "Plate"/"Membrane"）。
pub fn modal_damping(ratio: f32, base: f32, slope: f32) -> f32 {
    (base + slope * (ratio - 1.0).max(0.0)).max(MIN_ZETA)
}

/// 增益补偿：`sqrt(ζ_ref/ζ)`，按模型钳位（MechanOdd 的 plate [0.5,32] /
pub fn gain_compensation(zeta: f32, reference: f32, ceiling: f32) -> f32 {
    libm::sqrtf(reference / zeta.max(MIN_ZETA)).clamp(0.5, ceiling.max(0.5))
}

/// 一维模态形状（pinned-pinned）：`sqrt(2)·sin(nπx)`；二阶耦合按
fn mode_shape_1d(n: u32, position: f32) -> f32 {
    libm::sqrtf(2.0) * libm::sinf(PI * position.clamp(0.0, 1.0) * n as f32)
}

/// 二维模态形状（simply-supported）：`2·sin(mπx)·sin(nπy)`（MechanOdd）。
fn mode_shape_2d(m: u32, n: u32, x: f32, y: f32) -> f32 {
    2.0 * libm::sinf(PI * x.clamp(0.0, 1.0) * m as f32)
        * libm::sinf(PI * y.clamp(0.0, 1.0) * n as f32)
}

/// 共振器参数（配置期使用；`process` 路径只读已经算好的系数）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModalParams {
    /// 基础阻尼比 ζ₀（0.0001..=1）。
    pub damping: f32,
    /// 频率斜坡 ζ₁（每单位频率比；0..=10）。
    pub damping_slope: f32,
    /// 弦刚度 B（0..=1；仅 String 用）。
    pub stiffness: f32,
    /// 弦↔梁 mix（0..=1；仅 Beam 用）。
    pub mix: f32,
    /// 二维纵横比 a（仅 Membrane / Plate 用）。
    pub aspect: f32,
    /// 激励位置 x（归一化 0..=1）。
    pub excitation_x: f32,
    /// 拾取位置 x（归一化 0..=1）。
    pub pickup_x: f32,
    /// 拾取位置 y（归一化 0..=1；二维模型用）。
    pub pickup_y: f32,
    /// 激励位置 y（归一化 0..=1；二维模型用）。
    pub excitation_y: f32,
    /// 双共振器耦合强度 k（0..=[`COUPLING_MAX`]；0 = 退化回第一期单共振器）。
    pub coupling: f32,
    /// 第二共振器相对基频的音高比（[`COUPLING_RATIO_MIN`]..=[`COUPLING_RATIO_MAX`]；
    pub coupling_ratio: f32,
}

impl Default for ModalParams {
    fn default() -> Self {
        Self {
            damping: 0.005,
            damping_slope: 0.02,
            stiffness: 0.0005,
            mix: 0.0,
            aspect: 1.0,
            excitation_x: 0.5,
            pickup_x: 0.5,
            pickup_y: 0.5,
            excitation_y: 0.5,
            coupling: 0.0,
            coupling_ratio: 1.0,
        }
    }
}

/// 一只模态共振器：至多 [`MAX_MODES`] 节带通级联（并联求和，SoA 布局），配置期分配。
#[derive(Debug, Clone)]
pub struct ModalResonator {
    b0: [f32; MAX_MODES],
    b2: [f32; MAX_MODES],
    a1: [f32; MAX_MODES],
    a2: [f32; MAX_MODES],
    base_w0: [f32; MAX_MODES],
    two_r: [f32; MAX_MODES],
    cur_pitch_ratio: f32,
    v1: [f32; MAX_MODES],
    v2: [f32; MAX_MODES],
    in_coupling: [f32; MAX_MODES],
    out_coupling: [f32; MAX_MODES],
    gains: [f32; MAX_MODES],
    /// 预乘 `out_coupling[i] * gains[i]`，省去逐样本 64 次乘法与 1 路数组访存。
    out_gain: [f32; MAX_MODES],
    active: usize,
    /// 所有模态状态均为精确零（未激励或自由衰减归零）；零激励时 O(1) 短路返回 0。
    idle_silent: bool,
    /// 激励平滑后的线性增益（`process` 只做一次一阶 lerp，不重算滤波器）。
    excitation_gain: f32,
    excitation_target: f32,
}

impl ModalResonator {
    /// 未配置的空共振器（0 个模态 ⇒ `process` 恒 0）。
    fn idle() -> Self {
        Self {
            b0: [0.0; MAX_MODES],
            b2: [0.0; MAX_MODES],
            a1: [0.0; MAX_MODES],
            a2: [0.0; MAX_MODES],
            base_w0: [0.0; MAX_MODES],
            two_r: [0.0; MAX_MODES],
            cur_pitch_ratio: 1.0,
            v1: [0.0; MAX_MODES],
            v2: [0.0; MAX_MODES],
            in_coupling: [0.0; MAX_MODES],
            out_coupling: [0.0; MAX_MODES],
            gains: [0.0; MAX_MODES],
            out_gain: [0.0; MAX_MODES],
            active: 0,
            idle_silent: true,
            excitation_gain: 1.0,
            excitation_target: 1.0,
        }
    }

    /// 按模型与基频配置全部模态（⛔ 配置期才调用；逐样本路径不碰）。
    pub fn configure(
        sample_rate: f32,
        f0_hz: f32,
        model: ModalModel,
        params: &ModalParams,
    ) -> Self {
        Self::configure_with_tilt(sample_rate, f0_hz, model, params, 0.5)
    }

    /// 按模型、基频与泛音频谱倾斜指数 `spectral_tilt` 配置全部模态（⛔ 配置期调用）。
    ///
    /// `spectral_tilt = 0.5` 与 [`Self::configure`] 完全等价（`ratio^-0.5`）；
    /// 更大的值压低高频泛音（木琴/尼龙弦/温润钢琴），更小的值提亮金属/拨弦泛音。
    pub fn configure_with_tilt(
        sample_rate: f32,
        f0_hz: f32,
        model: ModalModel,
        params: &ModalParams,
        spectral_tilt: f32,
    ) -> Self {
        let sr = crate::math::sanitise_sample_rate(sample_rate);
        let tilt = if spectral_tilt.is_finite() {
            spectral_tilt.clamp(0.0, 3.0)
        } else {
            0.5
        };
        let mut me = Self::idle();
        let ceiling = if model == ModalModel::Membrane {
            64.0
        } else {
            32.0
        };
        let reference = if model == ModalModel::Membrane {
            ZETA_REF_MEMBRANE
        } else {
            ZETA_REF_PLATE
        };
        for i in 0..MAX_MODES {
            let ratio = modal_ratio(i, model, params);
            let freq = f0_hz.max(1.0) * ratio;
            if freq >= sr * 0.495 {
                // 一维模型（String / Beam）频率比严格单调递增，越界后无须继续；
                // 二维模型（Membrane / Plate）按 (m, n) 行枚举，频率并非单调递增
                // （尤其当 aspect != 1 时），必须跳过超 Nyquist 模态而非提前截断。
                if matches!(model, ModalModel::String | ModalModel::Beam) {
                    break;
                }
                continue;
            }
            let slot = me.active;
            let zeta = modal_damping(ratio, params.damping, params.damping_slope);
            let f = ModalBiquad::bandpass(sr, freq, zeta);
            // Physical impulse scaling: decouple modal excitation amplitude from tiny
            // sin(w0) * zeta numerator so low-frequency / low-damping resonant modes
            // ring audibly instead of collapsing ~55 dB behind the attack transient.
            let modal_b0 = if (tilt - 0.5).abs() < 1.0e-6 {
                0.035 / libm::sqrtf(ratio.max(1.0))
            } else {
                0.035 * libm::powf(ratio.max(1.0), -tilt)
            };
            me.b0[slot] = modal_b0;
            me.b2[slot] = -modal_b0;
            me.a1[slot] = f.a1;
            me.a2[slot] = f.a2;
            me.base_w0[slot] = core::f32::consts::TAU * (freq / sr);
            me.two_r[slot] = 2.0 * libm::sqrtf(f.a2.max(0.0));
            let (g_in, g_out) = match model {
                ModalModel::String | ModalModel::Beam => (
                    mode_shape_1d((i + 1) as u32, params.excitation_x),
                    mode_shape_1d((i + 1) as u32, params.pickup_x),
                ),
                ModalModel::Membrane | ModalModel::Plate => {
                    let (m, n) = two_d_index(i);
                    (
                        mode_shape_2d(m, n, params.excitation_x, params.excitation_y),
                        mode_shape_2d(m, n, params.pickup_x, params.pickup_y),
                    )
                }
            };
            let g_comp = gain_compensation(zeta, reference, ceiling);
            me.in_coupling[slot] = g_in;
            me.out_coupling[slot] = g_out;
            me.gains[slot] = g_comp;
            me.out_gain[slot] = g_out * g_comp;
            me.active += 1;
        }
        me
    }

    /// 本共振器实际启用的模态数（0..=[`MAX_MODES`]）。
    pub fn active_modes(&self) -> usize {
        self.active
    }

    /// 只读某一模态的已配置读数（判据用；不在逐样本路径调用）。
    pub fn mode_reading(&self, index: usize) -> Option<ModalModeReading> {
        if index >= self.active {
            return None;
        }
        Some(ModalModeReading {
            in_coupling: self.in_coupling[index],
            out_coupling: self.out_coupling[index],
            gain_compensation: self.gains[index],
        })
    }

    /// 实时/离线连续弯音倍率（零堆分配，保留共振器状态无咔哒平滑旋转极点角频率）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        let r = if ratio.is_finite() {
            ratio.clamp(0.25, 4.0)
        } else {
            1.0
        };
        if (r - self.cur_pitch_ratio).abs() < 1e-5 {
            return;
        }
        self.cur_pitch_ratio = r;
        let n = self.active.min(MAX_MODES);
        for i in 0..n {
            let w = (self.base_w0[i] * r).clamp(1e-4, core::f32::consts::PI * 0.96);
            self.a1[i] = -self.two_r[i] * libm::cosf(w);
        }
    }

    /// 设置激励强度的目标值（velocity 映射后；内部做一阶平滑）。
    pub fn set_excitation_gain(&mut self, gain: f32) {
        self.excitation_target = gain.max(0.0);
    }

    /// note-on 语义：清空所有递推状态并把平滑器拉到目标值。
    pub fn reset(&mut self) {
        self.v1[..self.active].fill(0.0);
        self.v2[..self.active].fill(0.0);
        self.idle_silent = true;
        self.excitation_gain = self.excitation_target;
    }

    #[cold]
    fn sanitize_non_finite_states(&mut self, n: usize) {
        for i in 0..n {
            if !self.v1[i].is_finite() || !self.v2[i].is_finite() {
                self.v1[i] = 0.0;
                self.v2[i] = 0.0;
            }
        }
    }

    /// 逐样本处理：零分配、无锁、无 I/O（SoA 布局 + 无分支自动 SIMD 向量化 + 静音 O(1) 短路）。
    #[inline]
    pub fn process(&mut self, excitation: f32) -> f32 {
        self.excitation_gain += (self.excitation_target - self.excitation_gain) * (1.0 / 64.0);
        let x_raw = excitation * self.excitation_gain;
        let x = if x_raw.is_finite() { x_raw } else { 0.0 };
        let n = self.active.min(MAX_MODES);
        if n == 0 {
            return 0.0;
        }
        if x == 0.0 {
            if self.idle_silent {
                return 0.0;
            }
            let a1s = &self.a1[..n];
            let a2s = &self.a2[..n];
            let v1s = &mut self.v1[..n];
            let v2s = &mut self.v2[..n];
            let ogs = &self.out_gain[..n];
            let mut sum = 0.0_f32;
            for i in 0..n {
                let y = v1s[i];
                let nv1 = -a1s[i] * y + v2s[i];
                let nv2 = -a2s[i] * y;
                v1s[i] = flush_denormal(nv1);
                v2s[i] = flush_denormal(nv2);
                sum += y * ogs[i];
            }
            if sum == 0.0
                && self.v1[..n].iter().all(|&v| v == 0.0)
                && self.v2[..n].iter().all(|&v| v == 0.0)
            {
                self.idle_silent = true;
            }
            if sum.is_finite() {
                sum
            } else {
                self.sanitize_non_finite_states(n);
                0.0
            }
        } else {
            self.idle_silent = false;
            let b0s = &self.b0[..n];
            let b2s = &self.b2[..n];
            let a1s = &self.a1[..n];
            let a2s = &self.a2[..n];
            let v1s = &mut self.v1[..n];
            let v2s = &mut self.v2[..n];
            let in_cs = &self.in_coupling[..n];
            let ogs = &self.out_gain[..n];
            let mut sum = 0.0_f32;
            for i in 0..n {
                let xi = x * in_cs[i];
                let y = b0s[i] * xi + v1s[i];
                let nv1 = -a1s[i] * y + v2s[i];
                let nv2 = b2s[i] * xi - a2s[i] * y;
                v1s[i] = flush_denormal(nv1);
                v2s[i] = flush_denormal(nv2);
                sum += y * ogs[i];
            }
            if sum.is_finite() {
                sum
            } else {
                self.sanitize_non_finite_states(n);
                0.0
            }
        }
    }

    /// 块级自由衰减 + 激励处理（零分配、4 路模态展开 + 块末统一 flush_denormal，大幅提升缓存局部性与 SIMD 吞吐）。
    pub fn process_block(&mut self, excitations: &[f32], out: &mut [f32]) {
        let len = excitations.len().min(out.len());
        if len == 0 {
            return;
        }
        let n = self.active.min(MAX_MODES);
        if n == 0 {
            out[..len].fill(0.0);
            return;
        }
        // Fast path: all excitations in this block are zero (99% of modal decay tail).
        let all_zero_exc = excitations[..len].iter().all(|&e| e == 0.0);
        if all_zero_exc {
            if self.idle_silent {
                out[..len].fill(0.0);
                // Keep excitation_gain smoother converging consistently.
                if self.excitation_gain != self.excitation_target {
                    for _ in 0..len {
                        self.excitation_gain +=
                            (self.excitation_target - self.excitation_gain) * (1.0 / 64.0);
                    }
                }
                return;
            }
            if self.excitation_gain != self.excitation_target {
                for _ in 0..len {
                    self.excitation_gain +=
                        (self.excitation_target - self.excitation_gain) * (1.0 / 64.0);
                }
            }
            let a1s = &self.a1[..n];
            let a2s = &self.a2[..n];
            let v1s = &mut self.v1[..n];
            let v2s = &mut self.v2[..n];
            let ogs = &self.out_gain[..n];
            let mut any_non_finite = false;
            let n4 = n & !3;
            for dst in &mut out[..len] {
                let mut sum0 = 0.0_f32;
                let mut sum1 = 0.0_f32;
                let mut sum2 = 0.0_f32;
                let mut sum3 = 0.0_f32;
                let mut i = 0;
                while i < n4 {
                    let y0 = v1s[i];
                    let y1 = v1s[i + 1];
                    let y2 = v1s[i + 2];
                    let y3 = v1s[i + 3];
                    v1s[i] = -a1s[i] * y0 + v2s[i];
                    v1s[i + 1] = -a1s[i + 1] * y1 + v2s[i + 1];
                    v1s[i + 2] = -a1s[i + 2] * y2 + v2s[i + 2];
                    v1s[i + 3] = -a1s[i + 3] * y3 + v2s[i + 3];
                    v2s[i] = -a2s[i] * y0;
                    v2s[i + 1] = -a2s[i + 1] * y1;
                    v2s[i + 2] = -a2s[i + 2] * y2;
                    v2s[i + 3] = -a2s[i + 3] * y3;
                    sum0 += y0 * ogs[i];
                    sum1 += y1 * ogs[i + 1];
                    sum2 += y2 * ogs[i + 2];
                    sum3 += y3 * ogs[i + 3];
                    i += 4;
                }
                let mut sum = (sum0 + sum1) + (sum2 + sum3);
                while i < n {
                    let y = v1s[i];
                    v1s[i] = -a1s[i] * y + v2s[i];
                    v2s[i] = -a2s[i] * y;
                    sum += y * ogs[i];
                    i += 1;
                }
                if sum.is_finite() {
                    *dst = sum;
                } else {
                    any_non_finite = true;
                    *dst = 0.0;
                }
            }
            // Flush denormals once per block instead of per sample.
            let mut all_zero_state = true;
            for i in 0..n {
                let f1 = flush_denormal(self.v1[i]);
                let f2 = flush_denormal(self.v2[i]);
                self.v1[i] = f1;
                self.v2[i] = f2;
                if f1 != 0.0 || f2 != 0.0 {
                    all_zero_state = false;
                }
            }
            if any_non_finite {
                self.sanitize_non_finite_states(n);
            } else if all_zero_state {
                self.idle_silent = true;
            }
            return;
        }
        for i in 0..len {
            out[i] = self.process(excitations[i]);
        }
    }
}

/// 某一模态的只读读数（判据 / 诊断用）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModalModeReading {
    /// 输入耦合系数（激励点处的模态形状）。
    pub in_coupling: f32,
    /// 输出耦合系数（拾取点处的模态形状）。
    pub out_coupling: f32,
    /// 该模态已钳位的增益补偿因子。
    pub gain_compensation: f32,
}

/// 噪声 burst 激励（RipplerX / MechanOdd 的 noise source；第一期最简形）。
/// 确定性 xorshift32 双极性白噪 `[-1, 1]`（供 `NoiseBurst` 与 `BowExciter` 共享）。
#[inline]
fn xorshift32_bipolar(state: &mut u32) -> f32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    (x as f32 / (u32::MAX as f32)) * 2.0 - 1.0
}

/// 确定性噪声脉冲激励器（xorshift32 + 指数衰减包络）。
#[derive(Debug, Clone)]
pub struct NoiseBurst {
    state: u32,
    remaining: usize,
    total: usize,
    decay: f32,
    envelope: f32,
}

impl NoiseBurst {
    /// 构造：种子、burst 长度（帧）与逐样本衰减系数。
    pub fn new(seed: u32, frames: usize, decay: f32) -> Self {
        let total = frames.max(1);
        Self {
            state: seed.max(1),
            remaining: total,
            total,
            decay: decay.clamp(0.0, 1.0),
            envelope: 1.0,
        }
    }

    /// 重新配置 burst 长度与衰减系数（零分配，note-on 前调用）。
    pub fn reconfigure(&mut self, frames: usize, decay: f32) {
        self.total = frames.max(1);
        self.decay = if decay.is_finite() {
            decay.clamp(0.0, 0.9999)
        } else {
            0.995
        };
    }

    /// note-on 语义：重置播放游标（PRNG 状态保留）。
    pub fn restart(&mut self) {
        self.remaining = self.total;
        self.envelope = 1.0;
    }

    /// 下一个激励样本（burst 结束后恒 0）。
    #[inline]
    pub fn next_sample(&mut self) -> f32 {
        if self.remaining == 0 {
            return 0.0;
        }
        self.remaining -= 1;
        self.state ^= self.state << 13;
        self.state ^= self.state >> 17;
        self.state ^= self.state << 5;
        let white = (self.state as f32 / u32::MAX as f32) * 2.0 - 1.0;
        let envelope = self.envelope;
        let next = envelope * self.decay;
        self.envelope = if next < f32::MIN_POSITIVE { 0.0 } else { next };
        white * envelope
    }
}

/// mallet 激励：短脉冲 + 一阶低通成形（RipplerX 的 mallet 生成器思想；
#[derive(Debug, Clone)]
pub struct MalletExciter {
    lowpass: f32,
    remaining: usize,
    total: usize,
    hardness: f32,
}

impl MalletExciter {
    /// 构造：脉冲长度（帧）与硬度（越大越亮、越短）。
    pub fn new(frames: usize, hardness: f32) -> Self {
        let total = frames.max(1);
        Self {
            lowpass: 0.0,
            remaining: total,
            total,
            hardness: hardness.clamp(0.0, 1.0),
        }
    }

    /// 重新配置槌击脉宽与硬度（零分配，note-on 前调用）。
    pub fn reconfigure(&mut self, frames: usize, hardness: f32) {
        self.total = frames.max(1);
        self.hardness = if hardness.is_finite() {
            hardness.clamp(0.0, 1.0)
        } else {
            0.5
        };
    }

    /// note-on 语义：清掉低通状态并重新播放短脉冲。
    pub fn restart(&mut self) {
        self.lowpass = 0.0;
        self.remaining = self.total;
    }

    /// 下一个激励样本（脉冲结束后低通衰减到 0）。
    #[inline]
    pub fn next_sample(&mut self) -> f32 {
        if self.remaining == 0 {
            return 0.0;
        }
        let first = self.remaining == self.total;
        self.remaining -= 1;
        let impulse = if first { 1.0 } else { 0.0 };
        let a = 0.05 + 0.9 * self.hardness;
        self.lowpass += a * (impulse - self.lowpass);
        self.lowpass * 1.8
    }
}

/// 连续弓弦/吹管激励器（Helmholtz 粘滑软饱和反馈 + 低通松香微噪 + 门控包络）。
#[derive(Debug, Clone)]
pub struct BowExciter {
    seed: u32,
    state: u32,
    lp: f32,
    env: f32,
    fb_env: f32,
    gate_open: bool,
    attack_coeff: f32,
    release_coeff: f32,
    fb_env_coeff: f32,
}

impl BowExciter {
    /// 构造默认连续弓弦激励器（25 ms 起音 / 35 ms 释放，确定性种子）。
    #[must_use]
    pub fn new(seed: u32, sample_rate: f32) -> Self {
        let mut ex = Self {
            seed: if seed == 0 { 0xA511_E9B3 } else { seed },
            state: if seed == 0 { 0xA511_E9B3 } else { seed },
            lp: 0.0,
            env: 0.0,
            fb_env: 0.0,
            gate_open: false,
            attack_coeff: 0.001,
            release_coeff: 0.001,
            fb_env_coeff: 0.001,
        };
        ex.configure(sample_rate);
        ex
    }

    /// 按采样率更新起音/释放一阶平滑系数（仅配置/note-on 期调用）。
    pub fn configure(&mut self, sample_rate: f32) {
        let sr = if sample_rate.is_finite() && sample_rate >= 1_000.0 {
            sample_rate
        } else {
            crate::DEFAULT_SAMPLE_RATE_F32
        };
        self.attack_coeff = 1.0 - libm::expf(-1.0 / (0.025 * sr));
        self.release_coeff = 1.0 - libm::expf(-1.0 / (0.035 * sr));
        self.fb_env_coeff = 1.0 - libm::expf(-1.0 / (0.015 * sr));
    }

    /// 触发弓弦拉奏（开闸并重置确定性噪声相位）。
    pub fn restart(&mut self, sample_rate: f32) {
        self.configure(sample_rate);
        self.state = self.seed;
        self.lp = 0.0;
        self.env = 0.0;
        self.fb_env = 0.0;
        self.gate_open = true;
    }

    /// 松开弓弦（进入平滑释放阶段，让共振体自然余振）。
    #[inline]
    pub fn gate_off(&mut self) {
        self.gate_open = false;
    }

    /// 逐样本生成连续激励（零分配、有限值保证）。
    #[inline]
    pub fn next_sample(&mut self, feedback: f32) -> f32 {
        let target = if self.gate_open { 1.0 } else { 0.0 };
        let coeff = if self.gate_open {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.env += (target - self.env) * coeff;
        if self.env < 1e-6 && !self.gate_open {
            self.env = 0.0;
            return 0.0;
        }
        let white = xorshift32_bipolar(&mut self.state);
        self.lp += (white - self.lp) * 0.18;

        // Positive asymmetric Helmholtz stick-slip feedback with envelope-regulated bow
        // pressure: excites both even and odd string harmonics into a stable, audible
        // limit cycle without runaway blowup across pitch and damping ranges.
        let fb = if feedback.is_finite() {
            feedback.clamp(-1.5, 1.5)
        } else {
            0.0
        };
        self.fb_env = flush_denormal(self.fb_env + (fb.abs() - self.fb_env) * self.fb_env_coeff);
        let pressure = 1.0 / (1.0 + self.fb_env * 18.0);
        let bias = 0.35_f32;
        let stick =
            crate::math::fast_tanh_pade76(fb * 6.0 + bias) - crate::math::fast_tanh_pade76(bias);
        let rosin = self.lp * (0.018 + 0.035 * pressure);
        let drive = self.env * (rosin + 0.009 * pressure * stick);
        if drive.is_finite() { drive } else { 0.0 }
    }
}

/// 三种激励（瞬态噪声、槌击与连续弓弦/吹管）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalExcitation {
    /// 噪声 burst（确定种子）。
    NoiseBurst,
    /// mallet：短脉冲 + 一阶低通成形。
    Mallet,
    /// 连续弓弦/吹管激励（按住持续拉奏，松键平滑余振）。
    Bowed,
}

/// 双共振器模态声部（第二期，T-FIX-337）。
#[derive(Debug, Clone)]
pub struct ModalVoice {
    resonator: ModalResonator,
    resonator_b: ModalResonator,
    noise: NoiseBurst,
    mallet: MalletExciter,
    bow: BowExciter,
    excitation: ModalExcitation,
    /// 已钳位的耦合强度（note-on 时从 params 取）。
    coupling: f32,
    /// 最近一次 process 的两只输出（诊断 / 判据用，不在实时路径读取）。
    last_a: f32,
    last_b: f32,
}

impl ModalVoice {
    /// 空声部（配置期分配；`note_on` 前 process 输出 0）。
    pub fn new(sample_rate: f32, excitation: ModalExcitation) -> Self {
        let defaults = ModalParams::default();
        Self {
            resonator: ModalResonator::configure(sample_rate, 440.0, ModalModel::String, &defaults),
            resonator_b: ModalResonator::configure(
                sample_rate,
                440.0,
                ModalModel::String,
                &defaults,
            ),
            noise: NoiseBurst::new(0x9E37_79B9, 512, 0.995),
            mallet: MalletExciter::new(64, 0.5),
            bow: BowExciter::new(0xA511_E9B3, sample_rate),
            excitation,
            coupling: 0.0,
            last_a: 0.0,
            last_b: 0.0,
        }
    }

    /// 空声部（**不配置**任何模态；`process` 恒 0，第一次 `note_on` 才配置）。
    #[must_use]
    pub fn idle(excitation: ModalExcitation) -> Self {
        Self {
            resonator: ModalResonator::idle(),
            resonator_b: ModalResonator::idle(),
            noise: NoiseBurst::new(0x9E37_79B9, 512, 0.995),
            mallet: MalletExciter::new(64, 0.5),
            bow: BowExciter::new(0xA511_E9B3, crate::DEFAULT_SAMPLE_RATE_F32),
            excitation,
            coupling: 0.0,
            last_a: 0.0,
            last_b: 0.0,
        }
    }

    /// 本声部当前使用的激励类型。
    #[must_use]
    pub const fn excitation(&self) -> ModalExcitation {
        self.excitation
    }

    /// 切换声部激励类型（零分配，需配合下一次 note-on 生效）。
    pub fn set_excitation(&mut self, excitation: ModalExcitation) {
        self.excitation = excitation;
    }

    /// 配置噪声激励器的脉宽与衰减（零分配，note-on 前调用）。
    pub fn set_noise_shape(&mut self, frames: usize, decay: f32) {
        self.noise.reconfigure(frames, decay);
    }

    /// 配置槌击激励器的脉宽与硬度（零分配，note-on 前调用）。
    pub fn set_mallet_shape(&mut self, frames: usize, hardness: f32) {
        self.mallet.reconfigure(frames, hardness);
    }

    /// note-on：按 MIDI 音高 / velocity 配置两只共振器与激励（⛔ 不是逐样本路径）。
    pub fn note_on(
        &mut self,
        sample_rate: f32,
        model: ModalModel,
        midi_note: u8,
        velocity: u8,
        params: &ModalParams,
    ) {
        static MIDI_HZ_LUT: std::sync::OnceLock<[f32; 128]> = std::sync::OnceLock::new();
        let f0 = if midi_note < 128 {
            let lut = MIDI_HZ_LUT.get_or_init(|| {
                core::array::from_fn(|n| 440.0 * libm::powf(2.0, (n as i32 - 69) as f32 / 12.0))
            });
            lut[usize::from(midi_note)]
        } else {
            let semitones = i32::from(midi_note) - 69;
            440.0 * libm::powf(2.0, semitones as f32 / 12.0)
        };
        self.note_on_hz(sample_rate, model, f0, velocity, params);
    }

    /// note-on：直接给基频（引擎排音已算好 `freq_hz`，含调律与弯音）。
    pub fn note_on_hz(
        &mut self,
        sample_rate: f32,
        model: ModalModel,
        f0_hz: f32,
        velocity: u8,
        params: &ModalParams,
    ) {
        self.note_on_hz_tilted(sample_rate, model, f0_hz, velocity, params, 0.5);
    }

    /// note-on：直接给基频与泛音频谱倾斜指数 `spectral_tilt`。
    pub fn note_on_hz_tilted(
        &mut self,
        sample_rate: f32,
        model: ModalModel,
        f0_hz: f32,
        velocity: u8,
        params: &ModalParams,
        spectral_tilt: f32,
    ) {
        let f0 = if f0_hz.is_finite() && f0_hz > 0.0 {
            f0_hz
        } else {
            1.0
        };
        let ratio = params
            .coupling_ratio
            .clamp(COUPLING_RATIO_MIN, COUPLING_RATIO_MAX);
        self.coupling = params.coupling.clamp(0.0, COUPLING_MAX);
        let (f_plus, f_minus) = if self.coupling == 0.0 {
            (f0, f0)
        } else {
            coupled_eigenfrequencies(f0, f0 * ratio, self.coupling)
        };
        self.resonator =
            ModalResonator::configure_with_tilt(sample_rate, f_plus, model, params, spectral_tilt);
        let v = f32::from(velocity.clamp(1, 127)) / 127.0;
        self.resonator.set_excitation_gain(v);
        self.resonator.reset();
        if self.coupling == 0.0 {
            self.resonator_b = ModalResonator::idle();
        } else {
            self.resonator_b = ModalResonator::configure_with_tilt(
                sample_rate,
                f_minus,
                model,
                params,
                spectral_tilt,
            );
            self.resonator_b.set_excitation_gain(v * self.coupling);
            self.resonator_b.reset();
        }
        self.last_a = 0.0;
        self.last_b = 0.0;
        match self.excitation {
            ModalExcitation::NoiseBurst => self.noise.restart(),
            ModalExcitation::Mallet => self.mallet.restart(),
            ModalExcitation::Bowed => self.bow.restart(sample_rate),
        }
    }

    /// 设置实时/离线连续弯音偏移（单位：音分 `±4800`，零堆分配）。
    #[inline]
    pub fn set_pitch_bend_cents(&mut self, cents: f32) {
        let ratio = if cents.is_finite() && cents.abs() > 1e-4 {
            libm::powf(2.0, cents.clamp(-4800.0, 4800.0) / 1200.0)
        } else {
            1.0
        };
        self.resonator.set_pitch_ratio(ratio);
        if self.coupling > 0.0 {
            self.resonator_b.set_pitch_ratio(ratio);
        }
    }

    /// 释放连续激励门控（对瞬态激励无操作；对 `Bowed` 进入平滑释放并自然余振）。
    #[inline]
    pub fn note_off(&mut self) {
        if self.excitation == ModalExcitation::Bowed {
            self.bow.gate_off();
        }
    }

    /// 逐样本：零分配、无锁、无 I/O。
    #[inline]
    pub fn process(&mut self) -> f32 {
        let source = match self.excitation {
            ModalExcitation::NoiseBurst => self.noise.next_sample(),
            ModalExcitation::Mallet => self.mallet.next_sample(),
            ModalExcitation::Bowed => self.bow.next_sample(self.last_a),
        };
        let a = self.resonator.process(source);
        self.last_a = a;
        let out = if self.coupling == 0.0 {
            self.last_b = 0.0;
            a
        } else {
            let b = self.resonator_b.process(source);
            self.last_b = b;
            a + b
        };
        if out.is_finite() { out } else { 0.0 }
    }

    /// 块级累加输出到 `out`（零分配，瞬态激励走 64 帧块级快路径，返回本块最大绝对值供静音回收）。
    pub fn process_block_add(&mut self, out: &mut [f32], gain: f32) -> f32 {
        if out.is_empty() || gain == 0.0 || !gain.is_finite() {
            return 0.0;
        }
        // Bowed excitation uses per-sample feedback (`last_a`), so delegate directly.
        if self.excitation == ModalExcitation::Bowed {
            let mut max_abs = 0.0_f32;
            for dst in out.iter_mut() {
                let s = self.process() * gain;
                *dst += s;
                let a = s.abs();
                if a > max_abs {
                    max_abs = a;
                }
            }
            return max_abs;
        }
        let mut exc_buf = [0.0_f32; 64];
        let mut a_buf = [0.0_f32; 64];
        let mut b_buf = [0.0_f32; 64];
        let mut max_abs = 0.0_f32;
        for chunk in out.chunks_mut(64) {
            let n = chunk.len();
            match self.excitation {
                ModalExcitation::NoiseBurst => {
                    for slot in &mut exc_buf[..n] {
                        *slot = self.noise.next_sample();
                    }
                }
                ModalExcitation::Mallet => {
                    for slot in &mut exc_buf[..n] {
                        *slot = self.mallet.next_sample();
                    }
                }
                ModalExcitation::Bowed => {
                    unreachable!("Bowed returns early before transient chunk loop")
                }
            }
            self.resonator.process_block(&exc_buf[..n], &mut a_buf[..n]);
            if self.coupling == 0.0 {
                self.last_a = a_buf[n - 1];
                self.last_b = 0.0;
                for i in 0..n {
                    let s = a_buf[i] * gain;
                    if s.is_finite() {
                        chunk[i] += s;
                        let a = s.abs();
                        if a > max_abs {
                            max_abs = a;
                        }
                    }
                }
            } else {
                self.resonator_b
                    .process_block(&exc_buf[..n], &mut b_buf[..n]);
                self.last_a = a_buf[n - 1];
                self.last_b = b_buf[n - 1];
                for i in 0..n {
                    let s = (a_buf[i] + b_buf[i]) * gain;
                    if s.is_finite() {
                        chunk[i] += s;
                        let a = s.abs();
                        if a > max_abs {
                            max_abs = a;
                        }
                    }
                }
            }
        }
        max_abs
    }

    /// 最近一次 process 的两只共振器输出（只读诊断，⛔ 不用于逐样本控制）。
    pub fn last_outputs(&self) -> (f32, f32) {
        (self.last_a, self.last_b)
    }

    /// 当前已钳位的耦合强度（判据用）。
    pub fn coupling(&self) -> f32 {
        self.coupling
    }
}

/// 并联耦合两只振子的两个简正频率（`k` 已是 0..=[`COUPLING_MAX`]）。
fn coupled_eigenfrequencies(f1: f32, f2: f32, k: f32) -> (f32, f32) {
    let a = 0.5 * (f1 * f1 + f2 * f2);
    let d = 0.5 * (f1 * f1 - f2 * f2);
    let c = k * f1 * f2;
    let root = libm::sqrtf(d * d + c * c);
    let hi = libm::sqrtf((a + root).max(0.0));
    let lo = libm::sqrtf((a - root).max(0.0));
    (hi, lo)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    #[test]
    fn string_law_is_harmonic_with_stiffness_stretch() {
        for k in 1..=8 {
            let plain = string_ratio(k, 0.0);
            assert!((plain - k as f32).abs() < 1e-4, "B=0 必须是谐波列");
            let stiff = string_ratio(k, 0.5);
            let expected = k as f32 * libm::sqrtf(1.0 + 0.5 * k as f32 * k as f32);
            assert!((stiff - expected).abs() < 1e-4);
            assert!(stiff >= plain, "刚度只能把分音向上拉");
        }
    }

    #[test]
    fn beam_law_morphs_string_to_quadratic() {
        for n in 1..=8 {
            let f = n as f32;
            assert!((beam_ratio(n, 0.0) - f).abs() < 1e-4, "mix=0 是柔弦");
            assert!((beam_ratio(n, 1.0) - f * f).abs() < 1e-4, "mix=1 是 n² 梁");
            let mid = beam_ratio(n, 0.5);
            assert!(mid >= f && mid <= f * f, "中间 mix 必须连续夹在两者之间");
            if n > 1 {
                assert!(mid > f, "高分音必须被拉伸");
            }
        }
    }

    #[test]
    fn membrane_and_plate_laws_match_the_cookbook() {
        for (m, n) in [(1, 1), (2, 1), (3, 2), (5, 4)] {
            let a = 1.0;
            let mf = (m * m + n * n) as f32;
            assert!((membrane_ratio(m, n, a) - libm::sqrtf(mf) / libm::sqrtf(2.0)).abs() < 1e-4);
            assert!((plate_ratio(m, n, a) - mf / 2.0).abs() < 1e-4);
        }
        let a = 2.0;
        assert!((membrane_ratio(1, 1, a) - 1.0).abs() < 1e-4);
        assert!((plate_ratio(1, 1, a) - 1.0).abs() < 1e-4);
        let expected = (4.0 + (2.0 / a) * (2.0 / a)) / (1.0 + 1.0 / (a * a));
        assert!((plate_ratio(2, 2, a) - expected).abs() < 1e-4);
    }

    #[test]
    fn two_d_index_enumerates_each_pair_once() {
        let first: Vec<_> = (0..10).map(two_d_index).collect();
        assert_eq!(
            first,
            vec![
                (1, 1),
                (2, 1),
                (2, 2),
                (3, 1),
                (3, 2),
                (3, 3),
                (4, 1),
                (4, 2),
                (4, 3),
                (4, 4)
            ]
        );
    }

    #[test]
    fn damping_ramp_and_gain_compensation_are_bounded() {
        assert!((modal_damping(1.0, 0.01, 0.02) - 0.01).abs() < 1e-6);
        assert!((modal_damping(11.0, 0.01, 0.02) - 0.21).abs() < 1e-6);
        assert!(gain_compensation(0.0001, 0.01, 32.0) <= 32.0);
        assert!(gain_compensation(100.0, 0.01, 32.0) >= 0.5);
        assert!((gain_compensation(0.01, 0.01, 32.0) - 1.0).abs() < 1e-6);
    }

    fn render(model: ModalModel, f0: f32) -> Vec<f32> {
        let params = ModalParams::default();
        let mut resonator = ModalResonator::configure(SR, f0, model, &params);
        let mut mallet = MalletExciter::new(64, 0.5);
        resonator.reset();
        (0..4096)
            .map(|_| resonator.process(mallet.next_sample()))
            .collect()
    }

    #[test]
    fn impulse_response_is_audible_decaying_and_bit_deterministic() {
        for model in [
            ModalModel::String,
            ModalModel::Beam,
            ModalModel::Membrane,
            ModalModel::Plate,
        ] {
            let a = render(model, 220.0);
            let b = render(model, 220.0);
            assert!(
                a.iter().any(|s| s.abs() > 1e-4),
                "{model:?} 的冲激响应不能是静音"
            );
            let differing_bits = a
                .iter()
                .zip(b.iter())
                .filter(|(x, y)| x.to_bits() != y.to_bits())
                .count();
            assert_eq!(differing_bits, 0, "{model:?} 同输入两次渲染必须逐位一致");
            let early = a[..512].iter().map(|s| s * s).sum::<f32>();
            let late = a[3072..].iter().map(|s| s * s).sum::<f32>();
            assert!(late < early, "{model:?} 能量必须随时间衰减");
        }
    }

    #[test]
    fn configured_resonator_respects_the_mode_cap() {
        for model in [
            ModalModel::String,
            ModalModel::Beam,
            ModalModel::Membrane,
            ModalModel::Plate,
        ] {
            let r = ModalResonator::configure(SR, 440.0, model, &ModalParams::default());
            assert!(r.active_modes() > 0 && r.active_modes() <= MAX_MODES);
            assert!(r.mode_reading(0).is_some());
            assert!(r.mode_reading(MAX_MODES).is_none());
        }
    }

    #[test]
    fn a_single_resonator_voice_maps_note_and_velocity() {
        let mut soft = ModalVoice::new(SR, ModalExcitation::Mallet);
        let mut loud = ModalVoice::new(SR, ModalExcitation::Mallet);
        soft.note_on(SR, ModalModel::String, 69, 16, &ModalParams::default());
        loud.note_on(SR, ModalModel::String, 69, 127, &ModalParams::default());
        let a: Vec<f32> = (0..1024).map(|_| soft.process()).collect();
        let b: Vec<f32> = (0..1024).map(|_| loud.process()).collect();
        let energy = |out: &[f32]| out.iter().map(|s| s * s).sum::<f32>();
        assert!(
            energy(&a) > 0.0 && energy(&b) > energy(&a),
            "velocity 必须控制强度"
        );

        let mut low = ModalVoice::new(SR, ModalExcitation::NoiseBurst);
        low.note_on(SR, ModalModel::String, 57, 100, &ModalParams::default());
        let low_out: Vec<f32> = (0..1024).map(|_| low.process()).collect();
        assert!(low_out.iter().any(|s| s.abs() > 1e-5), "A3 必须真的发声");
    }

    #[test]
    fn noise_burst_is_deterministic_and_finite() {
        let mut a = NoiseBurst::new(12345, 256, 0.98);
        let mut b = NoiseBurst::new(12345, 256, 0.98);
        for _ in 0..256 {
            let x = a.next_sample();
            assert_eq!(x.to_bits(), b.next_sample().to_bits());
            assert!(x.is_finite() && x.abs() <= 1.0);
        }
        assert_eq!(a.next_sample(), 0.0, "burst 结束后必须归零");
    }

    /// 目标频率处的离散傅里叶幅度（测试专用；非实时路径）。
    fn magnitude_at(samples: &[f32], freq: f32) -> f32 {
        let w = 2.0 * core::f32::consts::PI * freq / SR;
        let coeff = 2.0 * libm::cosf(w);
        let mut s_prev = 0.0f32;
        let mut s_prev2 = 0.0f32;
        for &x in samples {
            let s = x + coeff * s_prev - s_prev2;
            s_prev2 = s_prev;
            s_prev = s;
        }
        let power = (s_prev2 * s_prev2 + s_prev * s_prev - coeff * s_prev * s_prev2).max(0.0);
        libm::sqrtf(power)
    }

    /// 在 `[lo, hi]` 内以 0.5 Hz 步长找最高峰（返回频率与幅度）。
    fn peak_in(samples: &[f32], lo: f32, hi: f32) -> (f32, f32) {
        let mut best = (lo, 0.0f32);
        let mut f = lo;
        while f <= hi {
            let m = magnitude_at(samples, f);
            if m > best.1 {
                best = (f, m);
            }
            f += 0.5;
        }
        best
    }

    fn render_voice(model: ModalModel, k: f32, ratio: f32, frames: usize) -> Vec<f32> {
        let mut voice = ModalVoice::new(SR, ModalExcitation::Mallet);
        let params = ModalParams {
            coupling: k,
            coupling_ratio: ratio,
            ..ModalParams::default()
        };
        voice.note_on(SR, model, 69, 127, &params);
        (0..frames).map(|_| voice.process()).collect()
    }

    #[test]
    fn coupled_eigenfrequencies_degenerate_at_zero_and_split_with_coupling() {
        let (hi0, lo0) = coupled_eigenfrequencies(440.0, 440.0, 0.0);
        assert!((hi0 - 440.0).abs() < 1e-4 && (lo0 - 440.0).abs() < 1e-4);
        let (hi_d, lo_d) = coupled_eigenfrequencies(440.0, 550.0, 0.0);
        assert!((hi_d - 550.0).abs() < 1e-4 && (lo_d - 440.0).abs() < 1e-4);

        let mut previous_split = 0.0f32;
        for k in [0.02f32, 0.05, 0.1, 0.2] {
            let (hi, lo) = coupled_eigenfrequencies(440.0, 440.0, k);
            let split = hi - lo;
            assert!(split > previous_split, "分裂必须随 k 单调增大");
            assert!(
                ((hi * hi + lo * lo) * 0.5 - 440.0 * 440.0).abs() < 1.0,
                "两简正频率的平方均值必须回到 f0²"
            );
            previous_split = split;
        }
        let (hi, lo) = coupled_eigenfrequencies(440.0, 440.0, 0.1);
        assert!((hi - 440.0 * libm::sqrtf(1.1)).abs() < 1e-3);
        assert!((lo - 440.0 * libm::sqrtf(0.9)).abs() < 1e-3);
    }

    #[test]
    fn zero_coupling_is_bit_identical_to_the_single_resonator() {
        let params = ModalParams {
            coupling: 0.0,
            ..ModalParams::default()
        };
        let mut voice = ModalVoice::new(SR, ModalExcitation::Mallet);
        voice.note_on(SR, ModalModel::String, 69, 127, &params);

        let mut reference = ModalResonator::configure(SR, 440.0, ModalModel::String, &params);
        reference.set_excitation_gain(1.0);
        reference.reset();
        let mut mallet = MalletExciter::new(64, 0.5);
        mallet.restart();

        let mut differing_bits = 0usize;
        for _ in 0..1024 {
            let source = mallet.next_sample();
            let expected = reference.process(source);
            let actual = voice.process();
            if expected.to_bits() != actual.to_bits() {
                differing_bits += 1;
            }
        }
        assert_eq!(differing_bits, 0, "k=0 必须与第一期单共振器逐位一致");
        assert_eq!(voice.coupling(), 0.0);
    }

    #[test]
    fn coupling_feeds_energy_into_the_second_resonator() {
        let mut silent_twin = ModalVoice::new(SR, ModalExcitation::Mallet);
        silent_twin.note_on(
            SR,
            ModalModel::String,
            69,
            127,
            &ModalParams {
                coupling: 0.0,
                ..ModalParams::default()
            },
        );
        let mut coupled = ModalVoice::new(SR, ModalExcitation::Mallet);
        coupled.note_on(
            SR,
            ModalModel::String,
            69,
            127,
            &ModalParams {
                coupling: 0.1,
                ..ModalParams::default()
            },
        );

        let mut silence_energy = 0.0f32;
        let mut coupled_energy = 0.0f32;
        for _ in 0..2048 {
            silent_twin.process();
            let (_, b0) = silent_twin.last_outputs();
            silence_energy += b0 * b0;
            coupled.process();
            let (_, b1) = coupled.last_outputs();
            coupled_energy += b1 * b1;
        }
        assert_eq!(silence_energy, 0.0, "k=0 时第二只必须完全没有能量");
        assert!(coupled_energy > 0.0, "k>0 时激励必须并联进入第二只");
    }

    #[test]
    fn coupling_splits_the_spectrum_into_two_peaks() {
        let spectrum = |k: f32| {
            let x = render_voice(ModalModel::String, k, 1.0, 16_384);
            let (hi, lo) = coupled_eigenfrequencies(440.0, 440.0, k);
            (
                peak_in(&x, lo - 8.0, lo + 8.0),
                peak_in(&x, hi - 8.0, hi + 8.0),
            )
        };
        let (lo_weak, hi_weak) = spectrum(0.1);
        let (lo_strong, hi_strong) = spectrum(0.2);
        assert!(lo_weak.1 > 0.2 && hi_weak.1 > 0.2, "弱耦合下两峰都必须在");
        assert!(
            lo_strong.1 > 0.2 && hi_strong.1 > 0.2,
            "强耦合下两峰都必须在"
        );
        let weak_split = hi_weak.0 - lo_weak.0;
        let strong_split = hi_strong.0 - lo_strong.0;
        assert!(
            weak_split > 10.0,
            "弱耦合也必须把两峰分开: lo={lo_weak:?} hi={hi_weak:?} split={weak_split}"
        );
        assert!(strong_split > weak_split, "耦合越强，两峰分得越开");
        assert!(
            hi_strong.0 > hi_weak.0 && lo_strong.0 < lo_weak.0,
            "两个峰必须对称地向外分开"
        );
    }

    #[test]
    fn coupling_is_finite_and_audible_for_every_model() {
        for model in [
            ModalModel::String,
            ModalModel::Beam,
            ModalModel::Membrane,
            ModalModel::Plate,
        ] {
            let plain = render_voice(model, 0.0, 1.0, 2048);
            let coupled = render_voice(model, 0.2, 1.0, 2048);
            let finite = coupled.iter().filter(|s| s.is_finite()).count();
            assert_eq!(finite, coupled.len(), "{model:?} 耦合输出必须有限");
            let peak = coupled.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(peak > 1e-4, "{model:?} 耦合后必须仍然发声");
            let differing = plain
                .iter()
                .zip(coupled.iter())
                .filter(|(a, b)| a.to_bits() != b.to_bits())
                .count();
            assert!(differing > 0, "{model:?} 耦合必须真的改变输出");
        }
    }

    #[test]
    fn plate_non_unit_aspect_does_not_truncate_lower_modes_after_nyquist_hit() {
        // aspect = 0.25, f0 = 1000 Hz at 48 kHz:
        // (5, 5) hits ratio 25.0 (25 kHz >= 23.76 kHz) at index 14,
        // while subsequent (6, 1) = 3.06 kHz, (7, 1) = 3.82 kHz, etc. are well below Nyquist.
        let params = ModalParams {
            aspect: 0.25,
            ..ModalParams::default()
        };
        let r = ModalResonator::configure(SR, 1000.0, ModalModel::Plate, &params);
        let expected_valid = (0..MAX_MODES)
            .filter(|&i| 1000.0 * modal_ratio(i, ModalModel::Plate, &params) < SR * 0.495)
            .count();
        assert_eq!(
            r.active_modes(),
            expected_valid,
            "2D Plate 遇到单个超 Nyquist 模态后不得截断后续低频有效模态"
        );
        assert!(
            r.active_modes() > 14,
            "应保留 (5,5) 之后的低频有效模态，实际仅 {}",
            r.active_modes()
        );
    }

    #[test]
    fn bowed_excitation_sustains_while_held_and_decays_after_note_off() {
        let mut voice = ModalVoice::new(SR, ModalExcitation::Bowed);
        let params = ModalParams {
            damping: 0.025,
            stiffness: 0.002,
            ..Default::default()
        };
        voice.note_on(SR, ModalModel::String, 62, 108, &params);

        // Hold for 0.6s: verify sustained energy in the latter half (0.3s..0.6s).
        let mut early_rms = 0.0f64;
        let mut late_rms = 0.0f64;
        let mut peak = 0.0_f32;
        let hold_frames = (SR * 0.6) as usize;
        let mid = hold_frames / 2;
        for i in 0..hold_frames {
            let s = voice.process();
            assert!(s.is_finite(), "bowed output must stay finite at frame {i}");
            peak = peak.max(s.abs());
            if i < mid {
                early_rms += f64::from(s) * f64::from(s);
            } else {
                late_rms += f64::from(s) * f64::from(s);
            }
        }
        early_rms = (early_rms / mid as f64).sqrt();
        late_rms = (late_rms / (hold_frames - mid) as f64).sqrt();
        assert!(
            late_rms > 0.05,
            "bowed voice should sustain audibly (> -26 dBFS) while held (early={early_rms}, late={late_rms})"
        );
        assert!(
            peak <= 1.0,
            "bowed voice self-oscillation should stay bounded <= 0 dBFS, got peak={peak:.3}"
        );

        // Release and verify smooth decay toward silence.
        voice.note_off();
        let release_frames = (SR * 0.8) as usize;
        let mut tail_rms = 0.0f64;
        let tail_start = release_frames - (SR * 0.1) as usize;
        for i in 0..release_frames {
            let s = voice.process();
            assert!(s.is_finite());
            if i >= tail_start {
                tail_rms += f64::from(s) * f64::from(s);
            }
        }
        tail_rms = (tail_rms / (release_frames - tail_start) as f64).sqrt();
        assert!(
            tail_rms < late_rms * 0.25,
            "bowed voice should decay after note_off (late={late_rms}, tail={tail_rms})"
        );
    }

    #[test]
    fn modal_process_block_matches_sample_by_sample_within_ulp() {
        let params = ModalParams::default();
        let mut v_scalar = ModalVoice::new(SR, ModalExcitation::Mallet);
        let mut v_block = ModalVoice::new(SR, ModalExcitation::Mallet);
        v_scalar.note_on(SR, ModalModel::String, 60, 110, &params);
        v_block.note_on(SR, ModalModel::String, 60, 110, &params);

        let n = 4096usize;
        let mut out_scalar = vec![0.0_f32; n];
        for s in &mut out_scalar {
            *s = v_scalar.process() * 0.75;
        }
        let mut out_block = vec![0.0_f32; n];
        v_block.process_block_add(&mut out_block, 0.75);

        let max_err = out_scalar
            .iter()
            .zip(out_block.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_err < 1e-5,
            "block modal render should match scalar within 1e-5 (max_err={max_err})"
        );
    }

    #[test]
    fn kalimba_low_damping_tail_remains_audible_after_attack() {
        let mut voice = ModalVoice::new(SR, ModalExcitation::Mallet);
        let params = ModalParams {
            damping: 0.00075,
            damping_slope: 0.0042,
            stiffness: 0.00035,
            mix: 0.06,
            aspect: 1.0,
            excitation_x: 0.36,
            excitation_y: 0.5,
            pickup_x: 0.6,
            pickup_y: 0.5,
            coupling: 0.06,
            coupling_ratio: 1.0,
        };
        voice.note_on(SR, ModalModel::Beam, 69, 100, &params);
        let total = (SR * 0.12) as usize;
        let out: Vec<f32> = (0..total).map(|_| voice.process()).collect();
        let tail_start = (SR * 0.02) as usize;
        let tail_end = (SR * 0.10) as usize;
        let tail_rms = (out[tail_start..tail_end].iter().map(|s| s * s).sum::<f32>()
            / (tail_end - tail_start) as f32)
            .sqrt();
        let tail_db = 20.0 * libm::log10f(tail_rms.max(1e-9));
        assert!(
            tail_db > -30.0,
            "modal tail 20-100ms must remain audible (> -30 dBFS), got {tail_db:.2} dBFS"
        );
    }
    #[test]
    fn modal_stiffness_preserves_fundamental_pitch_and_ratio_is_inert_without_coupling() {
        for stiffness in [0.0f32, 0.0005, 0.2, 0.5] {
            let params = ModalParams {
                stiffness,
                ..ModalParams::default()
            };
            let fundamental = modal_ratio(0, ModalModel::String, &params);
            assert!(
                (fundamental - 1.0).abs() < 1e-6,
                "stiffness={stiffness} shifted f0 to ratio {fundamental}"
            );
        }
        let params = ModalParams {
            stiffness: 0.2,
            ..ModalParams::default()
        };
        assert!(
            modal_ratio(1, ModalModel::String, &params) > 2.0,
            "stiffness must still stretch upper partials"
        );
        let centers: Vec<(f32, f32)> = [0.5f32, 1.0, 1.5, 3.0]
            .into_iter()
            .map(|ratio| {
                let rendered = render_voice(ModalModel::String, 0.0, ratio, 8192);
                peak_in(&rendered, 400.0, 480.0)
            })
            .collect();
        let reference = centers[1].0;
        for (ratio, (peak_hz, _)) in [0.5f32, 1.0, 1.5, 3.0].into_iter().zip(centers) {
            assert!(
                (peak_hz - reference).abs() < 3.0,
                "coupling=0 ratio={ratio} changed f0 peak from {reference} to {peak_hz}"
            );
        }
    }
}
