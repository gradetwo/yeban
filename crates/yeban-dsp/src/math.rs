//! 基础数学原语。[ARCH-RT-001] [ARCH-DET-001]
//!
//! Ported from synth-core (MIT, Copyright (c) 2026 GROOVE SYNTH GS-1 contributors)
//! `src/dsp/util.rs`（全量移植）+ `src/dsp/fmath.rs`（仅取 Padé `tanh` 思路，
//! 其余按 provenance §4 明确不移植）。
//!
//! 本模块只放**无状态**的纯函数：音高换算、软限幅、线性插值、共享 FFT。
//! 有状态的东西（RNG、噪声颜色、平滑器）在各自的模块里。
//!
//! ## 与来源的差异
//!
//! - 来源 `dsp/util.rs` 把 RNG 也放在这里；夜半把 [`crate::noise::Rng`] 移到
//!   `noise` 模块，避免"数学库"和"噪声源"互相拖带。
//! - 来源的 `exp2` 只是 `x.exp2()` 的别名（为 wasm 无 libm 构建服务）。
//!   夜半不是 `no_std`，因此保留它作为**语义命名**（音高换算全部以 2 的幂表达），
//!   但让它做参数钳制，避免 `NaN` 静默传播。
//! - ⭐ **本模块的超越函数一律走纯 Rust `libm`**（`libm::exp2f` / `libm::log2f` /
//!   `libm::expf` / `libm::sin` / `libm::cos`），⛔ 不再调用宿主 `f32::exp2`
//!   之类 [ARCH-DET-001]：宿主实现随平台而变 ⇒ 同一输入的增益/表值逐位不同 ⇒
//!   导出的 PCM 不可复现（任务单 `#233`）。`sqrt` 不在其列 —— IEEE 754 要求它
//!   **正确舍入**，各平台逐位相同。
//! - 新增 [`db_to_gain`] / [`gain_to_db`]：来源把 dB 换算散落在 `fx_shaping.rs`
//!   与 `engine` 里，夜半把它收敛成一处，并钉死"0 dB = 1.0、−∞ dB = 0.0"。

use crate::MIN_SAMPLE_RATE;

/// 音高换算用的 `2^x`。
///
/// `NaN` 输入返回 0，避免一次坏参数把整条信号链污染成 `NaN`
/// （实时路径上无法"报错", 只能把故障限制在局部）。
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
///
/// `soft_clip`（膝点 ~0.3）在响的复音总线上是可听的染色；这个版本只在最后几 dB
/// 弯曲，因此常规演奏保持干净，而瞬态仍被接住且不产生爆音 [ARCH-DSP-001]。
#[inline]
#[must_use]
pub fn soft_limit(x: f32) -> f32 {
    /// 线性区上界。低于它**不做任何**算术改写（`assert_eq!` 级别的透明）。
    const KNEE: f32 = 0.82;
    if !x.is_finite() {
        // ±inf 落在硬天花板上；NaN 归零而不是继续传播。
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
///
/// 来源：`synth-core/src/dsp/ladder.rs` 的 `fast_tanh`。用在饱和级里，
/// 精度要求由"听感"和"有界"决定，而不是由数值库决定。
#[inline]
#[must_use]
pub fn pade_tanh(x: f32) -> f32 {
    let x2 = x * x;
    (x * (27.0 + x2)) / (27.0 + 9.0 * x2)
}

/// [`pade_saturate`] 的钳位点。取 `3.0`：该处 `pade_tanh` 恰为 `1.0`，
/// 且是它的导数归零点（`pade_tanh_slope(3.0) == 0`）⇒ 钳位处 `C⁰` 连续。
pub const PADE_SATURATE_BOUND: f32 = 3.0;

/// [`pade_tanh`] 的**有界**版本：`|x| <= [`PADE_SATURATE_BOUND`]` 上取 Padé 值，
/// 之外钳在 `±1`。
///
/// ## 为什么需要它
///
/// [`pade_tanh`] 是 **Padé 逼近的一部分**，只在 `|x| < 3` 附近跟随真 `tanh`：
/// 导数在 `x = 3` 处归零、**再往外重新爬升**，而曲线本身朝 `x / 9` 发散。
/// 于是"把驱动拧大"在 `|x| > 3` 之后会出现**反向**效果 —— 输入越大、输出越大，
/// 波形重新变陡，听感是"越推越炸、越推越响"，而不是饱和。
///
/// 饱和级必须**单调且有界**，否则它不是一个饱和级。本函数在 `x = 3`（此处
/// `pade_tanh(3) = 3·36/108 = 1.0`，**逐位精确等于 1**）之后钳住，因此：
///
/// - `|x| <= 3`：与 [`pade_tanh`] **逐位相同**（既有饱和级调用的就是这个区间）；
/// - `|x| > 3`：输出恰好 `±1`，导数归零 —— 这就是"推到底"的硬限幅，与
///   [`soft_limit`] 的 `≥ 1` 分支同一条口径；
/// - 全程单调非减、处处有限、`f(-x) = -f(x)`。
///
/// ⚠ 钳位**不是**为了"保护数值"，是为了**修正逼近的失效域**：真 `tanh` 在这一段
/// 本就贴到 1，钳住它才是对真值的更好逼近。
#[inline]
#[must_use]
pub fn pade_saturate(x: f32) -> f32 {
    if x.is_nan() {
        // 与 [`soft_limit`] 同口径：`NaN` 归零而不是沿四级积分器传下去。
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
///
/// 化简后为 `(x² − 9)² / (9(3 + x²)²)`，`x = 0` 处恰 `1`、`|x| → 3` 处降到 `0`、
/// 再往外重新爬升（Padé 逼近在 `|x| > 3` 之后不再单调，与 [`pade_tanh`] 的
/// 同一条已知局限）。**非有限**输入归 `0`（饱和级会把它当"不可用的斜率"跳过归一化）。
///
/// 用途见 [`crate::tape`]：把曲线沿 x 轴平移（`tape_asym`）之后，工作点的斜率
/// 由 `1` 掉到 `pade_tanh'(g·asym)` ⇒ 小信号增益跟着掉。要"只改谐波、不改电平"
/// 就必须按这条斜率把增益除回去。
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
///
/// 每个需要采样率的入口都先过这里：`0`/负数/`NaN` 会让系数变成 `inf` 或 `NaN`。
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
///
/// 这是喂给**递归状态**（反馈环、延迟线、单极点/双二阶状态、包络跟随器）的输入
/// 样本的入口守卫。本 crate 已有三处同类守卫（`compressor` 与 `channel_strip` 各自的
/// `finite_or_zero`、`limiter` 的 `nan_to_zero`），三者口径**互有差别**（见下）；本函数
/// 补的是**递归**这一条：有限状态里一旦写进 `NaN`／`±∞`，`state = a·state + b·x` 的
/// 每一次迭代都把它原样留下（`NaN · 0 = NaN`、`∞ · 0.9 = ∞`），因此 `reset()` 之外
/// **没有任何出路**，湿路从此永久坏掉。实时路径上无法报错，只能在入口就地回落。
///
/// 与相邻口径的差别（**不是**同义词，别混用）：
///
/// - [`crate::meter::sanitize_sample`]（`channel_strip` 的入口用它）把幅度也钳到
///   `±16`，那是**电平**口径；
/// - `limiter` 的 `nan_to_zero` 只归零 `NaN`、**保留** `±∞`（它的窗口峰值证明需要
///   无穷大可见）；
/// - 本函数归零 `NaN` 与 `±∞`，且**不**钳制有限幅度 ⇒ 对任何有限输入逐位恒等，
///   既有输出一个比特都不改。
///
/// 它**不**承诺"有限但极大的输入不会溢出"：`3e38 · 8` 仍是 `∞`。那条由调用方的
/// 电平口径负责（同 [`crate::meter::sanitize_sample`]）。
#[inline]
#[must_use]
pub(crate) fn finite_or_zero(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}

/// 原地迭代基 2 复数变换（正向或逆向）。
///
/// 由两处非音频速率的消费者共用：波表导入分析（[`crate::oscillator`]）。
/// `f64` 与直白实现在这里是合适的——它不在渲染循环里。
///
/// **全定义（不 panic、不分配、不改一个比特）**：`n` 不是 2 的幂、`n < 2`、或两条
/// 切片长度不匹配时，一律原样返回。基 2 蝶形**只**在 2 的幂上有定义 —— 位反转置换
/// 与"每级跨度翻倍"的蝶形会给出一对越过 `n` 的下标：本机 release 档实测
/// `index out of bounds: the len is 3 but the index is 3`（3、5、6、12、100、1000
/// 都给出同一类越界）。因此这一条**必须**是入口处的真守卫，不能只写成
/// `debug_assert!`：断言在 release 档被整个编译掉，剩下的是越界下标；而
/// `0.is_power_of_two() == false`，断言排在长度守卫之前时连**空输入**都会在 debug
/// 档 panic，与本函数自己的契约（"长度不足 2 … 直接返回、不 panic"）相反。
///
/// 判据 [`tests::fft_rejects_every_degenerate_length_bit_for_bit`] 钉住"退化长度原样
/// 返回"，[`tests::the_power_of_two_transform_is_frozen_bit_for_bit`] 钉住"2 的幂长度
/// 的输出逐位未变"。
pub fn fft(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    if im.len() != n || n < 2 || !n.is_power_of_two() {
        return;
    }

    // 位反转置换。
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

    // 蝶形：每级跨度翻倍。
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
