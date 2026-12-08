//! 基础数学原语。[ARCH-RT-001] [ARCH-DET-001]

use crate::MIN_SAMPLE_RATE;

/// 音高换算用的 `2^x`。
#[inline]
#[must_use]
pub fn exp2(x: f32) -> f32 {
    let value = libm::exp2f(x);
    if value.is_finite() { value } else { 0.0 }
}

/// 十二平均律 MIDI 音高（允许小数）转 Hz，A4 = 440 Hz。
#[inline]
#[must_use]
pub fn note_to_hz(note: f32) -> f32 {
    440.0 * exp2((note - 69.0) / 12.0)
}

/// 半音偏移对应的频率倍率。
#[inline]
#[must_use]
pub fn semitone_ratio(semitones: f32) -> f32 {
    exp2(semitones / 12.0)
}

/// dB 转线性增益（0 dB = 1.0）。
#[inline]
#[must_use]
pub fn db_to_gain(db: f32) -> f32 {
    /// `20 * log10(2)`，即一个八度/一倍增益对应的 dB 数。
    const DB_PER_OCTAVE: f32 = 6.020_6;
    if db <= -120.0 {
        0.0
    } else {
        exp2(db / DB_PER_OCTAVE)
    }
}

/// 线性增益转 dB；0 返回 [`f32::NEG_INFINITY`]。
#[inline]
#[must_use]
pub fn gain_to_db(gain: f32) -> f32 {
    /// `20 * log10(2)`，与 [`db_to_gain`] 共用同一常数。
    const DB_PER_OCTAVE: f32 = 6.020_6;
    if gain <= 0.0 {
        f32::NEG_INFINITY
    } else {
        DB_PER_OCTAVE * libm::log2f(gain)
    }
}

/// 线性插值：`t = 0` 取 `a`，`t = 1` 取 `b`。
#[inline]
#[must_use]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// 带线性区的软限幅：`|x| <= KNEE` 时**逐位透明**，之上平滑压缩，绝不越过 ±1。
#[inline]
#[must_use]
pub fn soft_limit(x: f32) -> f32 {
    /// 线性区上界。低于它**不做任何**算术改写（`assert_eq!` 级别的透明）。
    const KNEE: f32 = 0.82;
    if !x.is_finite() {
        return if x.is_nan() { 0.0 } else { x.signum() };
    }
    let magnitude = x.abs();
    if magnitude <= KNEE {
        return x;
    }
    let over = (magnitude - KNEE) / (1.0 - KNEE);
    let shaped = KNEE + (1.0 - KNEE) * (1.0 - libm::expf(-over));
    if shaped >= 1.0 {
        x.signum()
    } else {
        shaped.copysign(x)
    }
}

/// Padé 逼近的 `tanh`：廉价、平滑、在有效区间内单调。
#[inline]
#[must_use]
pub fn pade_tanh(x: f32) -> f32 {
    let x2 = x * x;
    (x * (27.0 + x2)) / (27.0 + 9.0 * x2)
}

/// [`pade_saturate`] 的钳位点。取 `3.0`：该处 `pade_tanh` 恰为 `1.0`，
pub const PADE_SATURATE_BOUND: f32 = 3.0;

/// [`pade_tanh`] 的**有界**版本：`|x| <= [`PADE_SATURATE_BOUND`]` 上取 Padé 值，
#[inline]
#[must_use]
pub fn pade_saturate(x: f32) -> f32 {
    if x.is_nan() {
        return 0.0;
    }
    if x >= PADE_SATURATE_BOUND {
        return 1.0;
    }
    if x <= -PADE_SATURATE_BOUND {
        return -1.0;
    }
    pade_tanh(x)
}

/// [`pade_tanh`] 的导数：`d/dx [ x(27 + x²) / (27 + 9x²) ] = 9(x² − 9)² / (27 + 9x²)²`。
#[inline]
#[must_use]
pub fn pade_tanh_slope(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let shifted = x * x - 9.0;
    let denominator = 9.0 * (3.0 + x * x) * (3.0 + x * x);
    (shifted * shifted) / denominator
}

/// 把采样率钳制到 [`MIN_SAMPLE_RATE`] 之上。
#[inline]
#[must_use]
pub(crate) fn sanitise_sample_rate(sample_rate: f32) -> f32 {
    if sample_rate.is_finite() {
        sample_rate.max(MIN_SAMPLE_RATE)
    } else {
        MIN_SAMPLE_RATE
    }
}

/// 把**非有限**样本归零；**有限样本逐位不变**（含 `±0.0` 与次正规数）。
#[inline]
#[must_use]
pub(crate) fn finite_or_zero(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}

/// 原地迭代基 2 复数变换（正向或逆向）。
pub fn fft(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    if im.len() != n || n < 2 || !n.is_power_of_two() {
        return;
    }

    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut half = 1usize;
    while half < n {
        let span = half * 2;
        let angle = core::f64::consts::TAU / span as f64 * if inverse { 1.0 } else { -1.0 };
        let (twiddle_re, twiddle_im) = (libm::cos(angle), libm::sin(angle));
        let mut base = 0usize;
        while base < n {
            let (mut wr, mut wi) = (1.0f64, 0.0f64);
            for k in 0..half {
                let (ar, ai) = (re[base + k], im[base + k]);
                let (br, bi) = (re[base + k + half], im[base + k + half]);
                let (vr, vi) = (br * wr - bi * wi, br * wi + bi * wr);
                re[base + k] = ar + vr;
                im[base + k] = ai + vi;
                re[base + k + half] = ar - vr;
                im[base + k + half] = ai - vi;
                let next_wr = wr * twiddle_re - wi * twiddle_im;
                wi = wr * twiddle_im + wi * twiddle_re;
                wr = next_wr;
            }
            base += span;
        }
        half = span;
    }

    if inverse {
        let scale = 1.0 / n as f64;
        for value in re.iter_mut() {
            *value *= scale;
        }
        for value in im.iter_mut() {
            *value *= scale;
        }
    }
}
