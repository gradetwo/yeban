//! 采样库编辑的纯 DSP 件：基频测量、音准校正、力度层合成、RMS 归一。

use libm::{cos, log2, sin, sqrt};

use crate::MIN_SAMPLE_RATE;
use crate::vocal_pitch_shift::{
    MAX_SHIFT_CENTS, PitchShiftConfig, PitchShiftReceipt, PitchShifter, estimate_period_tracked,
};

/// 力度层合成的高通截止（Hz）：报告口径 ">2.2 kHz"。
pub const LAYER_CUTOFF_HZ: f32 = 2200.0;

/// 力度层合成后开头淡入（ms）：压住高通启动瞬态（见 [`synthesize_layer`]）。
pub const LAYER_FADE_IN_MS: f32 = 5.0;

/// 音准校正的死区（音分）：|偏差| ≤ 此值不处理 —— 既是 ±0.5 cent 的验收口径，
pub const TUNE_DEADBAND_CENTS: f32 = 0.5;

/// 基频测量的窗长（采样数，与 [`crate::vocal_pitch_shift::DEFAULT_ESTIMATION_WINDOW_SAMPLES`] 同值）。
pub const MEASURE_WINDOW_SAMPLES: usize = 2048;

/// 基频测量的窗 hop（采样数）。
pub const MEASURE_HOP_SAMPLES: usize = 1024;

/// 采样库编辑的 DSP 错误（纯值，无 I/O）。
#[derive(Debug, Clone, PartialEq)]
pub enum SampleEditError {
    /// 输入全静音（RMS 为 0）：归一化没有可缩放的东西。
    Silence,
    /// 输入太短，连一个估计窗都放不下。
    TooShort,
    /// 没有一个窗估计出周期（能量为零 / 自相关峰值过低 / 不在 50–1000 Hz 内）。
    NoFundamental,
    /// 要求移调的量超过移调器上限（±1200 音分 = ±一个八度）：这不是"跑调"，
    ShiftTooLarge {
        /// 要求的移调量（音分）。
        cents: f32,
    },
    /// 目标 RMS 非法（非有限或 ≤0）。
    InvalidTargetRms(f32),
    /// 采样率太低，高通截止已越过 Nyquist（`sample_rate <= 2 × 2200 Hz`）。
    SampleRateTooLow(f32),
}

impl core::fmt::Display for SampleEditError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Silence => write!(formatter, "输入全静音，无法归一化"),
            Self::TooShort => write!(formatter, "输入太短，放不下一个估计窗"),
            Self::NoFundamental => write!(formatter, "没有估计出基频"),
            Self::ShiftTooLarge { cents } => write!(
                formatter,
                "要求移调 {cents:.1} 音分，超过移调器上限 ±{MAX_SHIFT_CENTS:.0} 音分：SFZ 映射可能错了"
            ),
            Self::InvalidTargetRms(target) => {
                write!(formatter, "目标 RMS {target} 非法（必须有限且 >0）")
            }
            Self::SampleRateTooLow(rate) => write!(
                formatter,
                "采样率 {rate} Hz 太低，高通截止 {LAYER_CUTOFF_HZ} Hz 已越过 Nyquist"
            ),
        }
    }
}

/// 一次基频测量的读数（回执的**唯一**来源：不从入参抄）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FundamentalMeasurement {
    /// 中位数基频（Hz）。
    pub hz: f64,
    /// 各窗估计相对中位数的最大偏离（音分）：测量稳不稳看它。
    pub spread_cents: f32,
    /// 成功估计的窗数。
    pub windows: usize,
}

/// 两个频率之间的音分差（`1200 × log2(m / t)`，正值 = 测得的比目标高）。
#[must_use]
pub fn cents_between(measured_hz: f64, target_hz: f64) -> f32 {
    (1200.0 * log2(measured_hz / target_hz)) as f32
}

/// 构造 `n` 点 Hann 窗。
fn build_hann_window(n: usize) -> Vec<f32> {
    let denom = (n - 1) as f64;
    (0..n)
        .map(|i| 0.5 * (1.0 - cos(2.0 * core::f64::consts::PI * i as f64 / denom) as f32))
        .collect()
}

/// 预计算并缓存标准 `MEASURE_WINDOW_SAMPLES` 点 Hann 窗，避免每次测基频重复调用 2048 次 `libm::cos`。
fn default_hann_window() -> &'static [f32] {
    static HANN_2048: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    HANN_2048
        .get_or_init(|| build_hann_window(MEASURE_WINDOW_SAMPLES))
        .as_slice()
}

/// 测量一个采样的基频：稳态窗＋逐窗跟踪＋中位数。
#[must_use]
pub fn measure_fundamental(samples: &[f32], sample_rate: f32) -> Option<FundamentalMeasurement> {
    if sample_rate < MIN_SAMPLE_RATE || samples.len() < MEASURE_WINDOW_SAMPLES {
        return None;
    }
    let len = samples.len();
    let start = len / 5;
    let end = len * 4 / 5;
    let hann = default_hann_window();
    let mut hann_dots = LagDotCache::new(hann, 0, MEASURE_WINDOW_SAMPLES.saturating_sub(1));
    let mut windowed = vec![0.0_f32; MEASURE_WINDOW_SAMPLES];
    let mut frequencies: Vec<f64> = Vec::new();
    let mut prev: Option<f32> = None;
    let mut pos = start;
    while pos + MEASURE_WINDOW_SAMPLES <= end {
        let window = &samples[pos..pos + MEASURE_WINDOW_SAMPLES];
        if let Some(period) = estimate_in_window_reused(
            window,
            hann,
            &mut hann_dots,
            &mut windowed,
            sample_rate,
            prev,
        ) {
            frequencies.push(f64::from(sample_rate) / f64::from(period));
            prev = Some(period);
        }
        pos += MEASURE_HOP_SAMPLES;
    }
    if frequencies.is_empty() {
        let window = &samples[start.min(len)..];
        if let Some(period) = estimate_in_window(window, sample_rate, None) {
            frequencies.push(f64::from(sample_rate) / f64::from(period));
        }
    }
    if frequencies.is_empty() {
        return None;
    }
    let mid = frequencies.len() / 2;
    let (left, median_ref, right) = frequencies.select_nth_unstable_by(mid, |a, b| {
        a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal)
    });
    let median = *median_ref;
    let min_hz = left.iter().copied().fold(median, f64::min);
    let max_hz = right.iter().copied().fold(median, f64::max);
    let spread = cents_between(min_hz, median)
        .abs()
        .max(cents_between(max_hz, median).abs());
    Some(FundamentalMeasurement {
        hz: median,
        spread_cents: spread,
        windows: frequencies.len(),
    })
}

/// 复用预计算 Hann 窗与 scratch 缓冲的窗内基频估计。
fn estimate_in_window_reused(
    window: &[f32],
    hann: &[f32],
    hann_dots: &mut LagDotCache<'_>,
    windowed: &mut [f32],
    sample_rate: f32,
    prev: Option<f32>,
) -> Option<f32> {
    if window.len() < MEASURE_WINDOW_SAMPLES.min(512) {
        return None;
    }
    for ((dst, &x), &w) in windowed.iter_mut().zip(window.iter()).zip(hann.iter()) {
        *dst = x * w;
    }
    let coarse = estimate_period_tracked(windowed, sample_rate, 0.5, prev)?;
    Some(refine_period_with_hann_cache(
        windowed, hann, hann_dots, coarse,
    ))
}

/// 一个窗内的基频估计（任意窗长回退路径）：Hann 窗 → 粗估计 → 精修，返回周期（采样数）。
fn estimate_in_window(window: &[f32], sample_rate: f32, prev: Option<f32>) -> Option<f32> {
    if window.len() < MEASURE_WINDOW_SAMPLES.min(512) {
        return None;
    }
    let n = window.len();
    let hann = build_hann_window(n);
    let mut hann_dots = LagDotCache::new(&hann, 0, n.saturating_sub(1));
    let mut windowed = vec![0.0_f32; n];
    estimate_in_window_reused(
        window,
        &hann,
        &mut hann_dots,
        &mut windowed,
        sample_rate,
        prev,
    )
}

/// 4 路展开的 `f64` 点积。
#[inline]
fn dot_f64(a: &[f32], b: &[f32]) -> f64 {
    let n = a.len().min(b.len());
    let a = &a[..n];
    let b = &b[..n];
    let mut s0 = 0.0_f64;
    let mut s1 = 0.0_f64;
    let mut s2 = 0.0_f64;
    let mut s3 = 0.0_f64;
    let (chunks_a, rem_a) = a.as_chunks::<4>();
    let (chunks_b, rem_b) = b.as_chunks::<4>();
    for (ca, cb) in chunks_a.iter().zip(chunks_b.iter()) {
        s0 += f64::from(ca[0]) * f64::from(cb[0]);
        s1 += f64::from(ca[1]) * f64::from(cb[1]);
        s2 += f64::from(ca[2]) * f64::from(cb[2]);
        s3 += f64::from(ca[3]) * f64::from(cb[3]);
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    for (&xa, &xb) in rem_a.iter().zip(rem_b.iter()) {
        sum += f64::from(xa) * f64::from(xb);
    }
    sum
}

/// 按整数滞后 `m` 惰性缓存 `sum_{n=0..u} x[n] * x[n + m]`，供 Catmull-Rom 权重线性组合复用。
struct LagDotCache<'a> {
    samples: &'a [f32],
    m_min: usize,
    entries: Vec<Option<(usize, f64)>>,
}

impl<'a> LagDotCache<'a> {
    fn new(samples: &'a [f32], m_min: usize, m_max: usize) -> Self {
        let cap = m_max.saturating_sub(m_min) + 1;
        Self {
            samples,
            m_min,
            entries: vec![None; cap],
        }
    }

    #[inline]
    fn dot(&mut self, m: usize, u: usize) -> f64 {
        let idx = m - self.m_min;
        if let Some((u_cached, sum_cached)) = self.entries[idx] {
            if u == u_cached {
                return sum_cached;
            }
            if u > u_cached && u - u_cached <= 8 {
                let mut sum = sum_cached;
                for n in u_cached..u {
                    sum += f64::from(self.samples[n]) * f64::from(self.samples[n + m]);
                }
                self.entries[idx] = Some((u, sum));
                return sum;
            }
            if u < u_cached && u_cached - u <= 8 {
                let mut sum = sum_cached;
                for n in u..u_cached {
                    sum -= f64::from(self.samples[n]) * f64::from(self.samples[n + m]);
                }
                self.entries[idx] = Some((u, sum));
                return sum;
            }
        }
        let sum = dot_f64(&self.samples[..u], &self.samples[m..m + u]);
        self.entries[idx] = Some((u, sum));
        sum
    }

    /// 借 Catmull-Rom 4 个常权重把 `sum_{n=0..u} x[n] * CR(x, n + k + t)` 因式分解为 4 次整数滞后点积。
    #[inline]
    fn mean_product_at_lag(&mut self, lag: f64) -> f64 {
        let len = self.samples.len();
        let usable = (len as f64 - lag - 2.0).floor() as usize;
        if usable == 0 {
            return f64::NEG_INFINITY;
        }
        let k = lag.floor() as usize;
        let t = lag - k as f64;
        let t2 = t * t;
        let t3 = t2 * t;
        let w0 = 0.5 * (-t + 2.0 * t2 - t3);
        let w1 = 0.5 * (2.0 - 5.0 * t2 + 3.0 * t3);
        let w2 = 0.5 * (t + 4.0 * t2 - 3.0 * t3);
        let w3 = 0.5 * (-t2 + t3);
        let d0 = self.dot(k - 1, usable);
        let d1 = self.dot(k, usable);
        let d2 = self.dot(k + 1, usable);
        let d3 = self.dot(k + 2, usable);
        (w0 * d0 + w1 * d1 + w2 * d2 + w3 * d3) / usable as f64
    }
}

/// 分数位置采样（Catmull-Rom 三次插值）：`pos` 越界时钳到端点（仅用于极端边界回退）。
fn fractional_sample(samples: &[f32], pos: f64) -> f64 {
    let len = samples.len();
    if len == 0 {
        return 0.0;
    }
    let clamped = pos.clamp(0.0, (len - 1) as f64);
    let i = clamped.floor() as usize;
    let t = clamped - i as f64;
    let get = |index: isize| -> f64 {
        let clamped_index = index.clamp(0, (len - 1) as isize) as usize;
        f64::from(samples[clamped_index])
    };
    let (p0, p1, p2, p3) = (
        get(i as isize - 1),
        get(i as isize),
        get(i as isize + 1),
        get(i as isize + 2),
    );
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t * t)
}

/// 分数滞后的自相关（按重叠点数归一的均值积）：极端边界回退路径。
fn mean_product_at_lag(samples: &[f32], lag: f64) -> f64 {
    let usable = (samples.len() as f64 - lag - 2.0).floor() as usize;
    if usable == 0 {
        return f64::NEG_INFINITY;
    }
    let mut sum = 0.0_f64;
    for n in 0..usable {
        sum += f64::from(samples[n]) * fractional_sample(samples, n as f64 + lag);
    }
    sum / usable as f64
}

/// 精修周期：以粗估计为中心 ±2% 做黄金分割搜索，最大化**窗归一化**的分数滞后自相关。
fn refine_period_with_hann_cache(
    windowed: &[f32],
    window: &[f32],
    hann_dots: &mut LagDotCache<'_>,
    coarse: f32,
) -> f32 {
    let coarse = f64::from(coarse);
    let (mut lo, mut hi) = (coarse * 0.98, coarse * 1.02);
    let len = windowed.len();
    let can_factor = lo.is_finite()
        && hi.is_finite()
        && lo >= 1.0
        && hi < (len as f64 - 2.0)
        && window.len() == len;
    let inv_phi = (sqrt(5.0) - 1.0) / 2.0;

    if can_factor {
        let k_min = lo.floor() as usize;
        let k_max = hi.floor() as usize;
        let mut sig_dots = LagDotCache::new(windowed, k_min - 1, k_max + 2);
        let mut score = |lag: f64| -> f64 {
            let numerator = sig_dots.mean_product_at_lag(lag);
            let denominator = hann_dots.mean_product_at_lag(lag);
            if denominator <= 0.0 || !numerator.is_finite() {
                return f64::NEG_INFINITY;
            }
            numerator / denominator
        };
        let mut c = hi - inv_phi * (hi - lo);
        let mut d = lo + inv_phi * (hi - lo);
        let mut fc = score(c);
        let mut fd = score(d);
        for _ in 0..40 {
            if fc > fd {
                hi = d;
                d = c;
                fd = fc;
                c = hi - inv_phi * (hi - lo);
                fc = score(c);
            } else {
                lo = c;
                c = d;
                fc = fd;
                d = lo + inv_phi * (hi - lo);
                fd = score(d);
            }
        }
        return ((lo + hi) / 2.0) as f32;
    }

    let score = |lag: f64| -> f64 {
        let numerator = mean_product_at_lag(windowed, lag);
        let denominator = mean_product_at_lag(window, lag);
        if denominator <= 0.0 || !numerator.is_finite() {
            return f64::NEG_INFINITY;
        }
        numerator / denominator
    };
    let mut c = hi - inv_phi * (hi - lo);
    let mut d = lo + inv_phi * (hi - lo);
    let mut fc = score(c);
    let mut fd = score(d);
    for _ in 0..40 {
        if fc > fd {
            hi = d;
            d = c;
            fd = fc;
            c = hi - inv_phi * (hi - lo);
            fc = score(c);
        } else {
            lo = c;
            c = d;
            fc = fd;
            d = lo + inv_phi * (hi - lo);
            fd = score(d);
        }
    }
    ((lo + hi) / 2.0) as f32
}

/// 音准校正：把样本的音高移动 `shift_cents` 音分（正值升高），**时长不变**。
pub fn correct_pitch(
    samples: &[f32],
    sample_rate: f32,
    shift_cents: f32,
) -> Result<(Vec<f32>, PitchShiftReceipt), SampleEditError> {
    if !shift_cents.is_finite() {
        return Err(SampleEditError::ShiftTooLarge { cents: shift_cents });
    }
    if shift_cents.abs() <= TUNE_DEADBAND_CENTS {
        return Ok((samples.to_vec(), PitchShiftReceipt::default()));
    }
    if shift_cents.abs() > MAX_SHIFT_CENTS {
        return Err(SampleEditError::ShiftTooLarge { cents: shift_cents });
    }
    let config = PitchShiftConfig {
        shift_cents,
        ..PitchShiftConfig::default()
    };
    let mut shifter = PitchShifter::new(sample_rate, config);
    let chunk = PitchShiftConfig::default().chunk_samples;
    let chunks = samples.len().div_ceil(chunk).max(1);
    let voiced = vec![true; chunks];
    Ok(shifter.process(samples, &voiced))
}

/// 力度层合成：取源采样的 >2.2 kHz 分量（四阶 Butterworth 高通，两节 RBJ 串联）。
pub fn synthesize_layer(samples: &[f32], sample_rate: f32) -> Result<Vec<f32>, SampleEditError> {
    if sample_rate <= 2.0 * LAYER_CUTOFF_HZ {
        return Err(SampleEditError::SampleRateTooLow(sample_rate));
    }
    const BUTTERWORTH_4_Q1: f64 = 0.541_196_100_146_197;
    const BUTTERWORTH_4_Q2: f64 = 1.306_562_964_876_376_6;
    let w0 = 2.0 * core::f64::consts::PI * f64::from(LAYER_CUTOFF_HZ) / f64::from(sample_rate);
    let cos_w0 = cos(w0);
    let sin_w0 = sin(w0);
    let hp_stage = |q: f64| -> (f64, f64, f64, f64, f64) {
        let alpha = sin_w0 / (2.0 * q);
        let inv_a0 = 1.0 / (1.0 + alpha);
        let b0 = (1.0 + cos_w0) * 0.5 * inv_a0;
        let b1 = -(1.0 + cos_w0) * inv_a0;
        let b2 = b0;
        let a1 = -2.0 * cos_w0 * inv_a0;
        let a2 = (1.0 - alpha) * inv_a0;
        (b0, b1, b2, a1, a2)
    };
    let (b0_1, b1_1, b2_1, a1_1, a2_1) = hp_stage(BUTTERWORTH_4_Q1);
    let (b0_2, b1_2, b2_2, a1_2, a2_2) = hp_stage(BUTTERWORTH_4_Q2);

    let mut out = Vec::with_capacity(samples.len());
    let (mut s1_x1, mut s1_x2, mut s1_y1, mut s1_y2) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
    let (mut s2_x1, mut s2_x2, mut s2_y1, mut s2_y2) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
    for &sample in samples {
        let x0 = f64::from(sample);
        let y1 = b0_1 * x0 + b1_1 * s1_x1 + b2_1 * s1_x2 - a1_1 * s1_y1 - a2_1 * s1_y2;
        s1_x2 = s1_x1;
        s1_x1 = x0;
        s1_y2 = s1_y1;
        s1_y1 = y1;
        let y2 = b0_2 * y1 + b1_2 * s2_x1 + b2_2 * s2_x2 - a1_2 * s2_y1 - a2_2 * s2_y2;
        s2_x2 = s2_x1;
        s2_x1 = y1;
        s2_y2 = s2_y1;
        s2_y1 = y2;
        out.push(y2 as f32);
    }
    let fade = ((LAYER_FADE_IN_MS / 1000.0 * sample_rate) as usize).min(out.len() / 2);
    if fade > 0 {
        let step = core::f64::consts::PI / fade as f64;
        let (sc, ss) = (cos(step), sin(step));
        let (mut re, mut im) = (1.0_f64, 0.0_f64);
        for sample in out.iter_mut().take(fade) {
            *sample *= (0.5 - 0.5 * re) as f32;
            let next_re = re * sc - im * ss;
            im = re * ss + im * sc;
            re = next_re;
        }
    }
    Ok(out)
}

/// 均方根（`f64` 累加：`f32` 累加在长样本上会丢精度）。
#[must_use]
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|x| f64::from(*x) * f64::from(*x)).sum();
    sqrt(sum / samples.len() as f64) as f32
}

/// RMS 归一：缩放到目标 RMS，返回（归一后样本，归一后峰值）。
pub fn normalize_rms(samples: &[f32], target_rms: f32) -> Result<(Vec<f32>, f32), SampleEditError> {
    if !target_rms.is_finite() || target_rms <= 0.0 {
        return Err(SampleEditError::InvalidTargetRms(target_rms));
    }
    let current = rms(samples);
    if current == 0.0 {
        return Err(SampleEditError::Silence);
    }
    let gain = target_rms / current;
    let mut peak = 0.0_f32;
    let out: Vec<f32> = samples
        .iter()
        .map(|x| {
            let y = *x * gain;
            peak = peak.max(y.abs());
            y
        })
        .collect();
    Ok((out, peak))
}
