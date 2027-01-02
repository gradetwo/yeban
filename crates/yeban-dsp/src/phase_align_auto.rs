//! 自动相位对齐：互相关测轨间延时（手动相位对齐第二层）。

/// 测量所需的最短公共长度（帧）。短于此的信号连一个相关峰都撑不起来。
pub const MIN_SIGNAL_FRAMES: usize = 1_024;

/// 分析窗口长度（帧）：5 秒 @ 48 kHz。整曲只量最响的 5 秒，成本有界。
pub const ANALYSIS_WINDOW_FRAMES: usize = 240_000;

/// 粗筛抽取倍数（块均值下采样）。
pub const DECIMATION: usize = 8;

/// 精修半径（采样）：粗 lag 附近 ±16 采样重算，覆盖抽取误差（±8）并留余量。
pub const REFINE_RADIUS: usize = 16;

/// 静音门限（RMS）：低于此视为无信号，拒绝测量（不返回假 lag）。
pub const SILENCE_RMS: f32 = 1e-6;

/// `High` 置信度的相关系数下界。
pub const CONFIDENCE_HIGH: f32 = 0.7;

/// `Medium` 置信度的相关系数下界（低于此为 `Low`）。
pub const CONFIDENCE_MEDIUM: f32 = 0.4;

/// 施加补偿的相关系数下界（调用方口径：低于此不值得动轨延时）。
pub const APPLY_MIN_CORRELATION: f32 = 0.3;

/// 互相关测量的失败原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeasureDelayError {
    /// 公共长度短于 [`MIN_SIGNAL_FRAMES`]。
    TooShort {
        /// 实际公共长度（帧）。
        frames: usize,
    },
    /// 基准轨在分析窗内静音（RMS < [`SILENCE_RMS`]）。
    SilentReference,
    /// 目标轨在分析窗内静音（RMS < [`SILENCE_RMS`]）。
    SilentTarget,
    /// `max_lag_samples` 为 0（搜索窗不存在）。
    InvalidMaxLag,
}

impl core::fmt::Display for MeasureDelayError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooShort { frames } => {
                write!(f, "信号太短，无法测量延时（公共长度 {frames} 帧）")
            }
            Self::SilentReference => write!(f, "基准轨在分析窗内静音，无法测量延时"),
            Self::SilentTarget => write!(f, "目标轨在分析窗内静音，无法测量延时"),
            Self::InvalidMaxLag => write!(f, "搜索窗 max_lag_samples 不能为 0"),
        }
    }
}

impl std::error::Error for MeasureDelayError {}

/// 测量结果的置信度分档（按 |ρ| 划档，见模块文档）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confidence {
    /// |ρ| ≥ 0.7：峰值清晰，可放心施加。
    High,
    /// 0.4 ≤ |ρ| < 0.7：峰值可辨，施加前宜人耳复核。
    Medium,
    /// |ρ| < 0.4：峰值不可信，调用方不应施加。
    Low,
}

impl Confidence {
    /// 契约字符串（进 MCP 响应 `confidence`）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    /// 按 |ρ| 划档（阈值见 [`CONFIDENCE_HIGH`] / [`CONFIDENCE_MEDIUM`]）。
    #[must_use]
    pub fn from_correlation(correlation: f32) -> Self {
        let magnitude = correlation.abs();
        if magnitude >= CONFIDENCE_HIGH {
            Self::High
        } else if magnitude >= CONFIDENCE_MEDIUM {
            Self::Medium
        } else {
            Self::Low
        }
    }
}

/// 一次互相关测量的结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DelayMeasurement {
    /// 目标轨相对基准轨的到达时差（采样，亚采样插值；> 0 = 目标轨晚到）。
    pub lag_samples: f64,
    /// [`Self::lag_samples`] 四舍五入到整数采样（补偿真正写入的值）。
    pub lag_samples_rounded: i32,
    /// 峰值归一化相关系数（有符号：负值 = 极性反转）。
    pub correlation: f32,
    /// 两轨极性是否相反（负峰胜出）。
    pub polarity_inverted: bool,
    /// 置信度分档（按 |ρ|）。
    pub confidence: Confidence,
    /// 分析窗起点（帧，相对输入起点）。
    pub window_start_frame: usize,
    /// 分析窗长度（帧）。
    pub window_frames: usize,
}

/// 找最响的窗口：按 4096 帧一块扫能量，优先选两条轨同时有信号且能量乘积最大的块；
/// 若整曲无重叠块，再回退到能量和最大的块。窗口以选定块为中心。
fn loudest_window(reference: &[f32], target: &[f32]) -> (usize, usize) {
    const BLOCK: usize = 4_096;
    let len = reference.len().min(target.len());
    if len <= ANALYSIS_WINDOW_FRAMES {
        return (0, len);
    }
    let mut best_joint_block = 0;
    let mut best_joint_score = 0.0_f64;
    let mut best_sum_block = 0;
    let mut best_sum_energy = f64::NEG_INFINITY;
    let mut start = 0;
    while start < len {
        let end = (start + BLOCK).min(len);
        let mut ref_energy = 0.0_f64;
        let mut tgt_energy = 0.0_f64;
        for index in start..end {
            let r = f64::from(reference[index]);
            let t = f64::from(target[index]);
            ref_energy += r * r;
            tgt_energy += t * t;
        }
        let joint = ref_energy * tgt_energy;
        if joint > best_joint_score {
            best_joint_score = joint;
            best_joint_block = start;
        }
        let sum = ref_energy + tgt_energy;
        if sum > best_sum_energy {
            best_sum_energy = sum;
            best_sum_block = start;
        }
        start = end;
    }
    let best_block = if best_joint_score > 0.0 {
        best_joint_block
    } else {
        best_sum_block
    };
    let half = (ANALYSIS_WINDOW_FRAMES - BLOCK) / 2;
    let window_start = best_block
        .saturating_sub(half)
        .min(len - ANALYSIS_WINDOW_FRAMES);
    (window_start, ANALYSIS_WINDOW_FRAMES)
}

/// 均方根（f64 累加）。
fn rms(signal: &[f32]) -> f32 {
    if signal.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0_f64;
    for &sample in signal {
        sum += f64::from(sample) * f64::from(sample);
    }
    (sum / signal.len() as f64).sqrt() as f32
}

/// 去均值（f64 均值；返回 f32 信号，逐位确定）。
fn remove_mean(signal: &[f32]) -> Vec<f32> {
    if signal.is_empty() {
        return Vec::new();
    }
    let mut sum = 0.0_f64;
    for &sample in signal {
        sum += f64::from(sample);
    }
    let mean = (sum / signal.len() as f64) as f32;
    signal.iter().map(|&sample| sample - mean).collect()
}

/// 块均值抽取（`DECIMATION` 倍下采样；尾部不足一块的丢弃）。
fn decimate(signal: &[f32]) -> Vec<f32> {
    let blocks = signal.len() / DECIMATION;
    let mut out = Vec::with_capacity(blocks);
    for block in 0..blocks {
        let mut sum = 0.0_f64;
        for index in 0..DECIMATION {
            sum += f64::from(signal[block * DECIMATION + index]);
        }
        out.push((sum / DECIMATION as f64) as f32);
    }
    out
}

/// 按“|lag| 最小、其次取正”的顺序枚举 lag（并列峰的裁决顺序，全函数共用）。
fn lags_by_abs_asc(max_lag: i32) -> Vec<i32> {
    let mut lags = Vec::with_capacity((2 * max_lag + 1).max(0) as usize);
    lags.push(0);
    for magnitude in 1..=max_lag {
        lags.push(magnitude);
        lags.push(-magnitude);
    }
    lags
}

/// 基于基 2 FFT 的全 lag 原始互相关（粗筛用，O(N log N)，线程局部复用计划与工作缓冲，零堆分配）：
fn with_coarse_cross_correlation_fft<R>(
    reference: &[f32],
    target: &[f32],
    f: impl FnOnce(&[f64], f64) -> R,
) -> R {
    use realfft::RealFftPlanner;
    use realfft::num_complex::Complex;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    struct CachedCrossCorrFft {
        r2c: Arc<dyn realfft::RealToComplex<f64>>,
        c2r: Arc<dyn realfft::ComplexToReal<f64>>,
        buf: Vec<f64>,
        ref_spec: Vec<Complex<f64>>,
        tgt_spec: Vec<Complex<f64>>,
        scratch: Vec<Complex<f64>>,
    }

    thread_local! {
        static PLANS: RefCell<BTreeMap<usize, CachedCrossCorrFft>> =
            const { RefCell::new(BTreeMap::new()) };
    }

    let n_ref = reference.len();
    let n_tgt = target.len();
    let n_fft = (n_ref + n_tgt).next_power_of_two().max(2);

    PLANS.with(|cell| {
        let mut map = cell.borrow_mut();
        let entry = map.entry(n_fft).or_insert_with(|| {
            let mut planner = RealFftPlanner::<f64>::new();
            let r2c = planner.plan_fft_forward(n_fft);
            let c2r = planner.plan_fft_inverse(n_fft);
            let scratch_len = r2c.get_scratch_len().max(c2r.get_scratch_len());
            CachedCrossCorrFft {
                buf: vec![0.0_f64; n_fft],
                ref_spec: r2c.make_output_vec(),
                tgt_spec: r2c.make_output_vec(),
                scratch: vec![Complex::new(0.0_f64, 0.0); scratch_len],
                r2c,
                c2r,
            }
        });

        for (slot, &sample) in entry.buf.iter_mut().zip(reference.iter()) {
            *slot = f64::from(sample);
        }
        entry.buf[n_ref..].fill(0.0);
        entry
            .r2c
            .process_with_scratch(&mut entry.buf, &mut entry.ref_spec, &mut entry.scratch)
            .expect("realfft forward length matches plan");

        for (slot, &sample) in entry.buf.iter_mut().zip(target.iter()) {
            *slot = f64::from(sample);
        }
        entry.buf[n_tgt..].fill(0.0);
        entry
            .r2c
            .process_with_scratch(&mut entry.buf, &mut entry.tgt_spec, &mut entry.scratch)
            .expect("realfft forward length matches plan");

        for (x, y) in entry.ref_spec.iter_mut().zip(entry.tgt_spec.iter()) {
            *x = x.conj() * *y;
        }
        entry.ref_spec[0].im = 0.0;
        if let Some(nyq) = entry.ref_spec.last_mut() {
            nyq.im = 0.0;
        }

        entry
            .c2r
            .process_with_scratch(&mut entry.ref_spec, &mut entry.buf, &mut entry.scratch)
            .expect("realfft inverse length matches plan");
        let inv_n = 1.0 / n_fft as f64;
        f(&entry.buf, inv_n)
    })
}

/// 信号平方前缀和（`prefix[i] = Σ_{0..i} signal[j]^2`，f64 累加），
fn energy_prefix(signal: &[f32]) -> Vec<f64> {
    let mut prefix = Vec::with_capacity(signal.len() + 1);
    prefix.push(0.0_f64);
    let mut acc = 0.0_f64;
    for &sample in signal {
        let v = f64::from(sample);
        acc += v * v;
        prefix.push(acc);
    }
    prefix
}

/// 逐 lag 归一化相关系数（f64 累加，精修用）：分子是重叠区的互相关，
fn normalized_correlation_with_prefix(
    reference: &[f32],
    target: &[f32],
    ref_prefix: &[f64],
    tgt_prefix: &[f64],
    lag: i32,
) -> f32 {
    let (ref_offset, target_offset, overlap) = if lag >= 0 {
        let lag = lag as usize;
        (
            0_usize,
            lag,
            reference.len().saturating_sub(lag).min(target.len()),
        )
    } else {
        let lag = (-lag) as usize;
        (
            lag,
            0_usize,
            target.len().saturating_sub(lag).min(reference.len()),
        )
    };
    if overlap == 0 {
        return 0.0;
    }
    let ref_energy = (ref_prefix[ref_offset + overlap] - ref_prefix[ref_offset]).max(0.0);
    let target_energy = (tgt_prefix[target_offset + overlap] - tgt_prefix[target_offset]).max(0.0);
    if ref_energy == 0.0 || target_energy == 0.0 {
        return 0.0;
    }
    let ref_slice = &reference[ref_offset..ref_offset + overlap];
    let tgt_slice = &target[target_offset..target_offset + overlap];
    let mut s0 = 0.0_f64;
    let mut s1 = 0.0_f64;
    let mut s2 = 0.0_f64;
    let mut s3 = 0.0_f64;
    let (ref_chunks, ref_rem) = ref_slice.as_chunks::<4>();
    let (tgt_chunks, tgt_rem) = tgt_slice.as_chunks::<4>();
    for (rc, tc) in ref_chunks.iter().zip(tgt_chunks.iter()) {
        s0 += f64::from(rc[0]) * f64::from(tc[0]);
        s1 += f64::from(rc[1]) * f64::from(tc[1]);
        s2 += f64::from(rc[2]) * f64::from(tc[2]);
        s3 += f64::from(rc[3]) * f64::from(tc[3]);
    }
    let mut numerator = (s0 + s1) + (s2 + s3);
    for (&x, &y) in ref_rem.iter().zip(tgt_rem.iter()) {
        numerator += f64::from(x) * f64::from(y);
    }
    (numerator / (ref_energy * target_energy).sqrt()) as f32
}

/// 按“|lag| 最小、其次取正”的顺序枚举闭区间 `[low, high]` 内的 lag。
fn lags_in_range_asc(low: i32, high: i32) -> Vec<i32> {
    let mut lags = Vec::with_capacity((high - low + 1).max(0) as usize);
    if low <= 0 && 0 <= high {
        lags.push(0);
    }
    let max_magnitude = low.unsigned_abs().max(high.unsigned_abs());
    for magnitude in 1..=max_magnitude {
        let magnitude = magnitude as i32;
        if low <= magnitude && magnitude <= high {
            lags.push(magnitude);
        }
        if low <= -magnitude && -magnitude <= high {
            lags.push(-magnitude);
        }
    }
    lags
}

/// 抛物线插值：三点相关系数（`center` 处取极值）顶点相对 `center` 的偏移，
fn parabolic_offset(before: f32, center: f32, after: f32) -> f64 {
    let denominator = f64::from(before) - 2.0 * f64::from(center) + f64::from(after);
    if denominator == 0.0 {
        return 0.0;
    }
    let offset = 0.5 * (f64::from(before) - f64::from(after)) / denominator;
    offset.clamp(-1.0, 1.0)
}

/// 测两条单声道信号的到达时差（归一化互相关，见模块文档）。
#[must_use = "测量失败必须由调用方处理，静默丢弃会产出假 lag"]
pub fn measure_delay(
    reference: &[f32],
    target: &[f32],
    max_lag_samples: usize,
) -> Result<DelayMeasurement, MeasureDelayError> {
    if max_lag_samples == 0 {
        return Err(MeasureDelayError::InvalidMaxLag);
    }
    let len = reference.len().min(target.len());
    if len < MIN_SIGNAL_FRAMES {
        return Err(MeasureDelayError::TooShort { frames: len });
    }
    let (window_start, window_frames) = loudest_window(reference, target);
    let ref_window = &reference[window_start..window_start + window_frames];
    let target_window = &target[window_start..window_start + window_frames];
    if rms(ref_window) < SILENCE_RMS {
        return Err(MeasureDelayError::SilentReference);
    }
    if rms(target_window) < SILENCE_RMS {
        return Err(MeasureDelayError::SilentTarget);
    }
    let reference = remove_mean(ref_window);
    let target = remove_mean(target_window);

    let max_lag = max_lag_samples as i32;
    let coarse_max = max_lag / DECIMATION as i32;
    let ref_coarse = decimate(&reference);
    let target_coarse = decimate(&target);
    let max_pos_lag = target_coarse.len();
    let max_neg_lag = ref_coarse.len();
    let best_coarse_lag =
        with_coarse_cross_correlation_fft(&ref_coarse, &target_coarse, |coarse_corr, inv_n| {
            let n_fft = coarse_corr.len();
            let mut best_coarse_lag = 0_i32;
            let mut best_coarse_abs = f64::NEG_INFINITY;
            for lag in lags_by_abs_asc(coarse_max) {
                let value = if lag >= 0 {
                    let idx = lag as usize;
                    if idx < max_pos_lag {
                        (coarse_corr[idx] * inv_n).abs()
                    } else {
                        0.0
                    }
                } else {
                    let k = (-lag) as usize;
                    if k < max_neg_lag {
                        (coarse_corr[n_fft - k] * inv_n).abs()
                    } else {
                        0.0
                    }
                };
                if value > best_coarse_abs * (1.0 + 1e-4) {
                    best_coarse_abs = value;
                    best_coarse_lag = lag;
                }
            }
            best_coarse_lag
        });

    let refine_low = (best_coarse_lag * DECIMATION as i32 - REFINE_RADIUS as i32).max(-max_lag);
    let refine_high = (best_coarse_lag * DECIMATION as i32 + REFINE_RADIUS as i32).min(max_lag);
    let ref_prefix = energy_prefix(&reference);
    let tgt_prefix = energy_prefix(&target);
    let mut best_lag = 0_i32;
    let mut best_rho = 0.0_f32;
    let mut best_abs = f32::NEG_INFINITY;
    use rayon::prelude::*;
    let refine_lags = lags_in_range_asc(refine_low, refine_high);
    let refine_rhos: Vec<(i32, f32)> = refine_lags
        .par_iter()
        .map(|&lag| {
            (
                lag,
                normalized_correlation_with_prefix(
                    &reference,
                    &target,
                    &ref_prefix,
                    &tgt_prefix,
                    lag,
                ),
            )
        })
        .collect();
    let mut rho_by_lag = std::collections::BTreeMap::new();
    for (lag, rho) in refine_rhos {
        rho_by_lag.insert(lag, rho);
        if rho.abs() > best_abs * (1.0 + 1e-6) {
            best_abs = rho.abs();
            best_rho = rho;
            best_lag = lag;
        }
    }

    let mut lag = f64::from(best_lag);
    if best_lag > refine_low
        && best_lag < refine_high
        && let (Some(&before), Some(&after)) = (
            rho_by_lag.get(&(best_lag - 1)),
            rho_by_lag.get(&(best_lag + 1)),
        )
    {
        lag += parabolic_offset(before, best_rho, after);
    }
    Ok(DelayMeasurement {
        lag_samples: lag,
        lag_samples_rounded: lag.round() as i32,
        correlation: best_rho,
        polarity_inverted: best_rho <= -APPLY_MIN_CORRELATION,
        confidence: Confidence::from_correlation(best_rho),
        window_start_frame: window_start,
        window_frames,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 确定性伪随机噪声（xorshift64；测试夹具专用，不进生产路径）。
    fn noise(seed: u64, len: usize) -> Vec<f32> {
        let mut state = seed | 1;
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            out.push((state >> 11) as f32 / (1u64 << 53) as f32 * 2.0 - 1.0);
        }
        out
    }

    /// 目标轨 = 基准轨延迟 `delay` 采样（前 `delay` 采样补 0）。
    fn delayed(signal: &[f32], delay: usize) -> Vec<f32> {
        let mut out = vec![0.0_f32; signal.len()];
        for (index, &sample) in signal.iter().enumerate() {
            if index + delay < out.len() {
                out[index + delay] = sample;
            }
        }
        out
    }

    /// 目标轨 = 基准轨延迟 `delay` 采样（线性插值，亚采样延迟）。
    fn delayed_fractional(signal: &[f32], delay: f64) -> Vec<f32> {
        let mut out = vec![0.0_f32; signal.len()];
        for (index, slot) in out.iter_mut().enumerate() {
            let source = index as f64 - delay;
            if source < 0.0 || source + 1.0 >= signal.len() as f64 {
                continue;
            }
            let base = source.floor() as usize;
            let alpha = (source - base as f64) as f32;
            *slot = signal[base] * (1.0 - alpha) + signal[base + 1] * alpha;
        }
        out
    }

    #[test]
    fn integer_lag_is_recovered_exactly() {
        let reference = noise(0x1234_5678_9abc_def0, 48_000);
        let target = delayed(&reference, 240);
        let measurement = measure_delay(&reference, &target, 2_400).expect("可测");
        assert_eq!(measurement.lag_samples_rounded, 240);
        assert!((measurement.lag_samples - 240.0).abs() < 0.05);
        assert!(measurement.correlation > 0.99);
        assert!(!measurement.polarity_inverted);
        assert_eq!(measurement.confidence, Confidence::High);
        assert_eq!(measurement.window_start_frame, 0);
    }

    #[test]
    fn negative_lag_is_recovered() {
        let target = noise(0xdead_beef_cafe_f00d, 48_000);
        let reference = delayed(&target, 120);
        let measurement = measure_delay(&reference, &target, 2_400).expect("可测");
        assert_eq!(measurement.lag_samples_rounded, -120);
        assert!(measurement.correlation > 0.99);
    }

    #[test]
    fn fractional_lag_interpolates() {
        let reference = noise(0x1111_2222_3333_4444, 96_000);
        let target = delayed_fractional(&reference, 240.4);
        let measurement = measure_delay(&reference, &target, 2_400).expect("可测");
        assert!((measurement.lag_samples - 240.4).abs() < 0.3);
        assert_eq!(measurement.lag_samples_rounded, 240);
        assert!(measurement.correlation > 0.8);
    }

    #[test]
    fn inverted_polarity_is_detected() {
        let reference = noise(0x5555_6666_7777_8888, 48_000);
        let mut target = delayed(&reference, 100);
        for sample in &mut target {
            *sample = -*sample;
        }
        let measurement = measure_delay(&reference, &target, 2_400).expect("可测");
        assert_eq!(measurement.lag_samples_rounded, 100);
        assert!(measurement.polarity_inverted);
        assert!(measurement.correlation < -0.99);
        assert_eq!(measurement.confidence, Confidence::High);
    }

    #[test]
    fn silence_is_an_error() {
        let reference = noise(0x9999_aaaa_bbbb_cccc, 48_000);
        let silent = vec![0.0_f32; 48_000];
        assert_eq!(
            measure_delay(&silent, &reference, 2_400),
            Err(MeasureDelayError::SilentReference)
        );
        assert_eq!(
            measure_delay(&reference, &silent, 2_400),
            Err(MeasureDelayError::SilentTarget)
        );
    }

    #[test]
    fn too_short_is_an_error() {
        let reference = noise(1, 100);
        let target = noise(2, 100);
        assert_eq!(
            measure_delay(&reference, &target, 100),
            Err(MeasureDelayError::TooShort { frames: 100 })
        );
        assert_eq!(
            measure_delay(&reference, &target, 0),
            Err(MeasureDelayError::InvalidMaxLag)
        );
    }

    #[test]
    fn uncorrelated_signals_have_low_correlation() {
        let reference = noise(0xaaaa_0000_1111_2222, 48_000);
        let target = noise(0xbbbb_3333_4444_5555, 48_000);
        let measurement = measure_delay(&reference, &target, 2_400).expect("可测");
        assert!(measurement.correlation.abs() < 0.1);
        assert_eq!(measurement.confidence, Confidence::Low);
    }

    #[test]
    fn periodic_signal_prefers_smallest_lag() {
        let mut reference = Vec::with_capacity(48_000);
        for index in 0..48_000 {
            reference.push((2.0 * core::f32::consts::PI * index as f32 / 480.0).sin());
        }
        let target = delayed(&reference, 600);
        let measurement = measure_delay(&reference, &target, 2_400).expect("可测");
        assert_eq!(measurement.lag_samples_rounded, 120);
        assert!(measurement.correlation > 0.99);
    }

    #[test]
    fn window_picks_loudest_region() {
        let mut reference = vec![0.0_f32; 48_000 * 48];
        let burst = noise(0x1234_9876_5432_10fe, 48_000 * 8);
        reference[48_000 * 40..].copy_from_slice(&burst);
        let target = delayed(&reference, 240);
        let measurement = measure_delay(&reference, &target, 2_400).expect("可测");
        assert_eq!(measurement.lag_samples_rounded, 240);
        assert!(measurement.window_start_frame >= 48_000 * 35);
        assert_eq!(measurement.window_frames, ANALYSIS_WINDOW_FRAMES);
    }

    #[test]
    fn identical_signals_have_zero_lag() {
        let reference = noise(0x7777_8888_9999_0000, 48_000);
        let target = reference.clone();
        let measurement = measure_delay(&reference, &target, 2_400).expect("可测");
        assert_eq!(measurement.lag_samples_rounded, 0);
        assert!(measurement.correlation > 0.999);
        assert!(!measurement.polarity_inverted);
    }

    #[test]
    fn window_prefers_overlapping_signal_over_solo_loud_burst() {
        let mut reference = vec![0.0_f32; 48_000 * 30];
        let mut target = vec![0.0_f32; 48_000 * 30];
        // Solo loud burst in target at t=2..6s (reference silent here)
        let loud = noise(0x1111_2222_3333_4444, 48_000 * 4);
        for (slot, s) in target[48_000 * 2..48_000 * 6].iter_mut().zip(loud.iter()) {
            *slot = *s * 0.9;
        }
        // Quieter overlapping region at t=20..26s with delay 120 samples
        let shared = noise(0x5555_6666_7777_8888, 48_000 * 6);
        for (slot, s) in reference[48_000 * 20..48_000 * 26]
            .iter_mut()
            .zip(shared.iter())
        {
            *slot = *s * 0.2;
        }
        let delayed_shared = delayed(&shared, 120);
        for (slot, s) in target[48_000 * 20..48_000 * 26]
            .iter_mut()
            .zip(delayed_shared.iter())
        {
            *slot = *s * 0.2;
        }
        let measurement =
            measure_delay(&reference, &target, 2_400).expect("应选中重叠窗口而非单轨响段");
        assert_eq!(measurement.lag_samples_rounded, 120);
        assert!(measurement.correlation > 0.9);
    }
}
