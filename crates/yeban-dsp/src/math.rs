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

/// 4 点 Catmull-Rom / Hermite 三次插值：`t = 0` 精确返回 `y0`，`t = 1` 精确返回 `y1`。
///
/// 全仓波表、延迟线、调制、磁带、切片、人声移调与 SFZ 采样器共用此唯一实现，
/// 各调用点仅负责各自环形/夹紧/定点寻址。
#[inline(always)]
#[must_use]
pub fn hermite4(ym1: f32, y0: f32, y1: f32, y2: f32, t: f32) -> f32 {
    let c0 = y0;
    let c1 = 0.5 * (y1 - ym1);
    let c2 = ym1 - 2.5 * y0 + 2.0 * y1 - 0.5 * y2;
    let c3 = 0.5 * (y2 - ym1) + 1.5 * (y0 - y1);
    ((c3 * t + c2) * t + c1) * t + c0
}

/// **连续中心恒等声相归一化**：`pan == 0` ⇒ `(1.0, 1.0)`，离开中心时按给定声相律连续衰减对侧声道，
/// 消除中心附近 3–6 dB 电平跳变，同时保持 `±1.0` 处 `(1, 0)/(0, 1)` 不削波。
#[inline]
#[must_use]
pub fn centered_pan_gains_with<F>(pan: f32, curve: F) -> (f32, f32)
where
    F: Fn(f32) -> (f32, f32),
{
    if !pan.is_finite() || pan == 0.0 {
        return (1.0, 1.0);
    }
    let clamped = pan.clamp(-1.0, 1.0);
    let (l, r) = curve(clamped);
    let (cl, cr) = curve(0.0);
    if clamped > 0.0 {
        let norm_l = if cl > 0.0 { (l / cl).min(1.0) } else { l };
        (norm_l, 1.0)
    } else {
        let norm_r = if cr > 0.0 { (r / cr).min(1.0) } else { r };
        (1.0, norm_r)
    }
}

/// True-pan / dual-pan 2×2 folding matrix (P1-5).
///
/// Unlike stereo balance (which drops the opposite channel at hard pan), this
/// folds the opposite channel into the target side while keeping dual-mono
/// `(1, 1)` unity-normalized so hard panning never clips by +6 dB.
/// `pan == 0.0` (or non-finite) returns `(l, r)` bit-for-bit unchanged.
#[inline]
#[must_use]
pub fn apply_true_pan(l: f32, r: f32, pan: f32) -> (f32, f32) {
    if !pan.is_finite() || pan == 0.0 {
        return (l, r);
    }
    let p = pan.clamp(-1.0, 1.0);
    if p < 0.0 {
        let s = -p;
        let half = 0.5 * s;
        (l * (1.0 - half) + r * half, r * (1.0 - s))
    } else {
        let s = p;
        let half = 0.5 * s;
        (l * (1.0 - s), r * (1.0 - half) + l * half)
    }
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

/// `[7/6]` 阶 Padé 有理逼近的 `tanh`：全实数域严格单调、奇对称、零超越函数调用，
/// 最大误差 `< 1e-4`（约 -80.4 dB），在 `±4.971787` 处连续衔接 `±1.0`。
#[inline]
#[must_use]
pub fn fast_tanh_pade76(x: f32) -> f32 {
    if !x.is_finite() {
        return if x.is_nan() { 0.0 } else { x.signum() };
    }
    let xc = x.clamp(-4.971_787, 4.971_787);
    let x2 = xc * xc;
    let num = xc * (135_135.0 + x2 * (17_325.0 + x2 * (378.0 + x2)));
    let den = 135_135.0 + x2 * (62_370.0 + x2 * (3_150.0 + 28.0 * x2));
    (num / den).clamp(-1.0, 1.0)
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

/// 次正规数归零（防止 IIR 尾音在无 FTZ 的平台上触发次正规慢路径）。
#[inline(always)]
#[must_use]
pub(crate) fn flush_denormal(x: f32) -> f32 {
    if x.abs() < f32::MIN_POSITIVE { 0.0 } else { x }
}

/// 有限值钳制到 `[low, high]`，非有限值回退到 `fallback`。
#[inline]
#[must_use]
pub(crate) fn clamp_or(value: f32, low: f32, high: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(low, high)
    } else {
        fallback
    }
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

/// 4 路展开累加切片平方和（`f64` 精度），供人声分段/细化/时域映射共用。
#[inline]
#[must_use]
pub fn sum_sq_slice(slice: &[f32]) -> f64 {
    let mut s0 = 0.0_f64;
    let mut s1 = 0.0_f64;
    let mut s2 = 0.0_f64;
    let mut s3 = 0.0_f64;
    let (chunks, rem) = slice.as_chunks::<4>();
    for &[a, b, c, d] in chunks {
        let a = f64::from(a);
        let b = f64::from(b);
        let c = f64::from(c);
        let d = f64::from(d);
        s0 += a * a;
        s1 += b * b;
        s2 += c * c;
        s3 += d * d;
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    for &sample in rem {
        let value = f64::from(sample);
        sum += value * value;
    }
    sum
}
