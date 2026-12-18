//! 电平计量原语：峰值/真峰值保持、RMS 一阶平滑、dBFS 换算、输入钳位与"取最新"判据。

/// 静音下限（dBFS）。UI 需要有限值做柱高映射时用它替代负无穷。
pub const SILENCE_FLOOR_DBFS: f32 = -120.0;

/// 线性幅度上限（4× 满量程 = +24.08 dBFS）。`NaN`/`±∞` 与越界有限值都被钳到这里。
pub const MAX_LINEAR_MAGNITUDE: f32 = 16.0;

/// 默认峰值释放速率（dB/s）：每秒回落 20 dB。
pub const DEFAULT_PEAK_DECAY_DB_PER_SEC: f32 = 20.0;

/// 默认平滑 RMS 一阶低通时间常数（秒）。
pub const DEFAULT_RMS_TIME_CONSTANT_SEC: f32 = 0.3;

/// 默认折算基准（量子/秒）：48 000 Hz ÷ 128 帧 = 375 Hz [ARCH-DET-001]。
pub const DEFAULT_QUANTA_PER_SECOND: f32 = 375.0;

/// 把单个样本钳到有限、有界的线性幅度（**不做任何分配**）。
#[inline]
#[must_use]
pub fn sanitize_sample(sample: f32) -> f32 {
    if sample.abs() <= MAX_LINEAR_MAGNITUDE {
        sample
    } else if sample.is_nan() {
        0.0
    } else {
        MAX_LINEAR_MAGNITUDE.copysign(sample)
    }
}

/// 等价于 `sanitize_sample(sample).abs()`，供电平检测器内层循环消除符号位往返。
#[inline(always)]
fn sanitize_magnitude(sample: f32) -> f32 {
    let mag = sample.abs();
    if mag <= MAX_LINEAR_MAGNITUDE {
        mag
    } else if sample.is_nan() {
        0.0
    } else {
        MAX_LINEAR_MAGNITUDE
    }
}

/// 线性幅度 → dBFS。`幅度 ≤ 0`（含 `NaN`）返回负无穷（**不是** `NaN`）。
#[must_use]
pub fn dbfs(amplitude: f32) -> f32 {
    if amplitude > 0.0 {
        20.0 * libm::log10f(amplitude)
    } else {
        f32::NEG_INFINITY
    }
}

/// 线性幅度 → dBFS，并按下限钳位（UI 柱高用）。
#[must_use]
pub fn dbfs_clamped(amplitude: f32, floor_dbfs: f32) -> f32 {
    if amplitude.is_nan() || amplitude <= 0.0 || (floor_dbfs >= -120.0 && amplitude <= 1e-6) {
        return floor_dbfs;
    }
    let value = dbfs(amplitude);
    if value < floor_dbfs {
        floor_dbfs
    } else {
        value
    }
}

/// "取最新"判据：候选帧的量子序号是否**不早于**已持有的值。
#[must_use]
pub const fn supersedes(candidate_quantum: u64, held_quantum: u64) -> bool {
    candidate_quantum >= held_quantum
}

/// 一个量子内的电平原语读数（线性幅度，全部有限）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LevelReading {
    /// 本量子瞬时峰值（立体声时是两声道最大绝对值，即"联动"读数）。
    pub peak: f32,
    /// 左声道瞬时峰值（**真实分声道**；单声道输入时与 `peak` 相同，
    pub peak_l: f32,
    /// 右声道瞬时峰值（同上）。
    pub peak_r: f32,
    /// 峰值保持（带指数释放）。
    pub peak_hold: f32,
    /// 本量子 RMS。
    pub rms: f32,
    /// 平滑 RMS（均方做一阶低通后开方）。
    pub rms_smoothed: f32,
}

impl LevelReading {
    /// 全静音读数（四项都是 `0.0`，**不是** `NaN`）。
    #[must_use]
    pub const fn silence() -> Self {
        Self {
            peak: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            peak_hold: 0.0,
            rms: 0.0,
            rms_smoothed: 0.0,
        }
    }

    /// 四项是否都是有限数（`NaN`/`±∞` 一律为假）。
    #[must_use]
    pub fn is_sane(&self) -> bool {
        self.peak.is_finite()
            && self.peak_l.is_finite()
            && self.peak_r.is_finite()
            && self.peak_hold.is_finite()
            && self.rms.is_finite()
            && self.rms_smoothed.is_finite()
    }

    /// 峰值 dBFS（`peak ≤ 0` ⇒ 负无穷）。
    #[must_use]
    pub fn peak_dbfs(&self) -> f32 {
        dbfs(self.peak)
    }

    /// 峰值保持 dBFS。
    #[must_use]
    pub fn peak_hold_dbfs(&self) -> f32 {
        dbfs(self.peak_hold)
    }

    /// 平滑 RMS 的 dBFS。
    #[must_use]
    pub fn rms_dbfs(&self) -> f32 {
        dbfs(self.rms_smoothed)
    }
}

/// 单节点电平检测器：**有状态**的峰值保持 + 平滑 RMS（零分配、零锁、零 I/O）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelDetector {
    /// 每量子峰值释放乘子（0..=1）。
    peak_release: f32,
    /// 每量子均方一阶低通系数（0..=1）。
    rms_coeff: f32,
    /// 峰值保持状态（线性）。
    peak_hold: f32,
    /// 平滑均方状态（线性平方域）。
    mean_square: f32,
}

impl Default for LevelDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl LevelDetector {
    /// **无弹道**检测器：峰值保持只升不降，平滑 RMS 等于本量子块 RMS。
    #[must_use]
    pub const fn silent() -> Self {
        Self {
            peak_release: 1.0,
            rms_coeff: 0.0,
            peak_hold: 0.0,
            mean_square: 0.0,
        }
    }

    /// 按默认口径（375 量子/s、20 dB/s、τ=300 ms）新建。
    #[must_use]
    pub fn new() -> Self {
        Self::with_ballistics(
            DEFAULT_QUANTA_PER_SECOND,
            DEFAULT_PEAK_DECAY_DB_PER_SEC,
            DEFAULT_RMS_TIME_CONSTANT_SEC,
        )
    }

    /// 按显式弹道参数新建。
    #[must_use]
    pub fn with_ballistics(
        quanta_per_second: f32,
        peak_decay_db_per_second: f32,
        rms_time_constant_seconds: f32,
    ) -> Self {
        let mut detector = Self {
            peak_release: 1.0,
            rms_coeff: 0.0,
            peak_hold: 0.0,
            mean_square: 0.0,
        };
        detector.set_ballistics(
            quanta_per_second,
            peak_decay_db_per_second,
            rms_time_constant_seconds,
        );
        detector
    }

    /// 重设弹道系数（**保留**当前电平状态）。快照切换时调用一次。
    pub fn set_ballistics(
        &mut self,
        quanta_per_second: f32,
        peak_decay_db_per_second: f32,
        rms_time_constant_seconds: f32,
    ) {
        let qps = if quanta_per_second.is_finite() && quanta_per_second > 0.0 {
            quanta_per_second
        } else {
            DEFAULT_QUANTA_PER_SECOND
        };
        let decay = if peak_decay_db_per_second.is_finite() {
            peak_decay_db_per_second.max(0.0)
        } else {
            DEFAULT_PEAK_DECAY_DB_PER_SEC
        };
        let tau = if rms_time_constant_seconds.is_finite() && rms_time_constant_seconds > 0.0 {
            rms_time_constant_seconds
        } else {
            1.0 / qps
        };
        self.peak_release = libm::powf(10.0, -decay / 20.0 / qps).clamp(0.0, 1.0);
        self.rms_coeff = libm::expf(-1.0 / (tau * qps)).clamp(0.0, 1.0);
    }

    /// 按 `sample_rate / block_frames` 重设弹道（沿用默认 dB/s 与 τ）。
    pub fn set_quanta_per_second(&mut self, quanta_per_second: f32) {
        self.set_ballistics(
            quanta_per_second,
            DEFAULT_PEAK_DECAY_DB_PER_SEC,
            DEFAULT_RMS_TIME_CONSTANT_SEC,
        );
    }

    /// 清空电平状态（系数保留）。
    pub fn reset(&mut self) {
        self.peak_hold = 0.0;
        self.mean_square = 0.0;
    }

    /// 当前峰值保持（线性）。
    #[must_use]
    pub const fn peak_hold(&self) -> f32 {
        self.peak_hold
    }

    /// 当前平滑均方（线性平方域）。
    #[must_use]
    pub const fn mean_square(&self) -> f32 {
        self.mean_square
    }

    /// 分析一个**单声道**量子。
    pub fn analyze(&mut self, samples: &[f32]) -> LevelReading {
        if samples.iter().all(|&s| s == 0.0) {
            return self.commit(0.0, 0.0, 0.0, 0.0);
        }
        let mut peak = 0.0f32;
        let mut sum_squares = 0.0f64;
        for &raw in samples {
            let magnitude = sanitize_magnitude(raw);
            if magnitude > peak {
                peak = magnitude;
            }
            let m64 = f64::from(magnitude);
            sum_squares += m64 * m64;
        }
        let mean_square = mean_of_squares(sum_squares, samples.len());
        self.commit(peak, peak, peak, mean_square)
    }

    /// 分析一个**立体声联动**量子：峰值取两声道最大绝对值，
    pub fn analyze_stereo(&mut self, left: &[f32], right: &[f32]) -> LevelReading {
        let frames = left.len().min(right.len());
        let left = &left[..frames];
        let right = &right[..frames];
        if left.iter().all(|&s| s == 0.0) && right.iter().all(|&s| s == 0.0) {
            return self.commit(0.0, 0.0, 0.0, 0.0);
        }
        let mut peak_l = 0.0f32;
        let mut peak_r = 0.0f32;
        let mut sum_squares = 0.0f64;
        for (&raw_l, &raw_r) in left.iter().zip(right.iter()) {
            let mag_l = sanitize_magnitude(raw_l);
            let mag_r = sanitize_magnitude(raw_r);
            if mag_l > peak_l {
                peak_l = mag_l;
            }
            if mag_r > peak_r {
                peak_r = mag_r;
            }
            let l64 = f64::from(mag_l);
            let r64 = f64::from(mag_r);
            sum_squares += l64 * l64 + r64 * r64;
        }
        let peak = peak_l.max(peak_r);
        let mean_square = mean_of_squares(sum_squares, frames.saturating_mul(2));
        self.commit(peak, peak_l, peak_r, mean_square)
    }

    /// 把本量子的 `peak` 与 `mean_square` 推进状态机并产出读数。
    fn commit(&mut self, peak: f32, peak_l: f32, peak_r: f32, mean_square: f32) -> LevelReading {
        self.peak_hold = (self.peak_hold * self.peak_release).max(peak);
        self.mean_square = self.rms_coeff * self.mean_square + (1.0 - self.rms_coeff) * mean_square;
        if !self.peak_hold.is_finite() {
            self.peak_hold = 0.0;
        }
        if !self.mean_square.is_finite() {
            self.mean_square = 0.0;
        }
        LevelReading {
            peak,
            peak_l,
            peak_r,
            peak_hold: self.peak_hold,
            rms: mean_square.max(0.0).sqrt(),
            rms_smoothed: self.mean_square.max(0.0).sqrt(),
        }
    }
}

/// 均方：`sum_squares / count`；`count == 0` 时返回 `0.0`（**不是** `0/0 = NaN`）。
fn mean_of_squares(sum_squares: f64, count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        (sum_squares / count as f64) as f32
    }
}

/// 默认过采样倍数（= 多相核的相位数）：**8×**。
pub const TRUE_PEAK_PHASES: usize = 8;

/// 按需的高倍数：**16×**（用 [`TruePeakDetector::with_oversampling`] 选择）。
pub const TRUE_PEAK_PHASES_HIGH: usize = 16;

/// 每个相位的抽头数（原型总系数 = 相位数 × 本值）。
pub const TRUE_PEAK_TAPS: usize = 32;

const _: () = assert!(TRUE_PEAK_TAPS.is_power_of_two());

/// 多相核的 Kaiser 窗形状参数 β。
pub const TRUE_PEAK_KAISER_BETA: f64 = 8.0;

/// 真峰值检测器引入的延迟（**基础采样率**样本）= `TRUE_PEAK_TAPS / 2`。
pub const TRUE_PEAK_LATENCY_SAMPLES: usize = TRUE_PEAK_TAPS / 2;

/// 8× 多相插值核：`TRUE_PEAK_KERNEL_8X[phase][m]` 乘 `x[i − m]`。
#[rustfmt::skip]
const TRUE_PEAK_KERNEL_8X: [[f32; TRUE_PEAK_TAPS]; 8] = [
        [
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        ],
        [
        0.0, 8.152421e-05, -0.0002190799, 0.0004751827, -0.00090775196, 0.0015891907, -0.0026080068, 0.0040724045,
        -0.0061187544, 0.008931006, -0.012784809, 0.018151874, -0.025972238, 0.03850026, -0.06286008, 0.13897151,
        0.9728006, -0.1047668, 0.05208859, -0.032205574, 0.021452215, -0.014655756, 0.010024599, -0.006762834,
        0.0044483184, -0.0028223635, 0.0017069085, -0.0009689487, 0.00050457544, -0.00023159875, 8.585293e-05, 0.0,
        ],
        [
        0.0, 0.00015172423, -0.0004079775, 0.0008855254, -0.0016930365, 0.0029668813, -0.004874663, 0.007622801,
        -0.0114740115, 0.016786985, -0.024106693, 0.034379996, -0.04952827, 0.07428005, -0.12429153, 0.2992099,
        0.8976297, -0.17400815, 0.09078673, -0.057148006, 0.038424704, -0.026402568, 0.018129943, -0.012265322,
        0.008084789, -0.005138158, 0.0031116072, -0.0017682825, 0.00092166936, -0.00042337287, 0.00015704789, 0.0,
        ],
        [
        0.0, 0.00019978156, -0.00053753494, 0.0011675733, -0.0022341665, 0.003919079, -0.006446927, 0.01009643,
        -0.015225845, 0.022330316, -0.03217268, 0.046099056, -0.06689301, 0.101596765, -0.17475536, 0.46877182,
        0.78128636, -0.20652907, 0.112291165, -0.07184805, 0.048733287, -0.033669084, 0.023206016, -0.015741976,
        0.010397815, -0.006618845, 0.0040135146, -0.002283269, 0.0011911606, -0.0005475823, 0.00020325602, 0.0,
        ],
        [
        0.0, 0.0002180515, -0.0005870637, 0.00127609, -0.002443917, 0.0042914045, -0.0070681493, 0.011086228,
        -0.01675081, 0.0246288, -0.03560598, 0.051270444, -0.07497156, 0.11543699, -0.20486532, 0.6340848,
        0.6340848, -0.20486532, 0.11543699, -0.07497156, 0.051270444, -0.03560598, 0.0246288, -0.01675081,
        0.011086228, -0.0070681493, 0.0042914045, -0.002443917, 0.00127609, -0.0005870637, 0.0002180515, 0.0,
        ],
        [
        0.0, 0.00020325602, -0.0005475823, 0.0011911606, -0.002283269, 0.0040135146, -0.006618845, 0.010397815,
        -0.015741976, 0.023206016, -0.033669084, 0.048733287, -0.07184805, 0.112291165, -0.20652907, 0.78128636,
        0.46877182, -0.17475536, 0.101596765, -0.06689301, 0.046099056, -0.03217268, 0.022330316, -0.015225845,
        0.01009643, -0.006446927, 0.003919079, -0.0022341665, 0.0011675733, -0.00053753494, 0.00019978156, 0.0,
        ],
        [
        0.0, 0.00015704789, -0.00042337287, 0.00092166936, -0.0017682825, 0.0031116072, -0.005138158, 0.008084789,
        -0.012265322, 0.018129943, -0.026402568, 0.038424704, -0.057148006, 0.09078673, -0.17400815, 0.8976297,
        0.2992099, -0.12429153, 0.07428005, -0.04952827, 0.034379996, -0.024106693, 0.016786985, -0.0114740115,
        0.007622801, -0.004874663, 0.0029668813, -0.0016930365, 0.0008855254, -0.0004079775, 0.00015172423, 0.0,
        ],
        [
        0.0, 8.585293e-05, -0.00023159875, 0.00050457544, -0.0009689487, 0.0017069085, -0.0028223635, 0.0044483184,
        -0.006762834, 0.010024599, -0.014655756, 0.021452215, -0.032205574, 0.05208859, -0.1047668, 0.9728006,
        0.13897151, -0.06286008, 0.03850026, -0.025972238, 0.018151874, -0.012784809, 0.008931006, -0.0061187544,
        0.0040724045, -0.0026080068, 0.0015891907, -0.00090775196, 0.0004751827, -0.0002190799, 8.152421e-05, 0.0,
        ],
];

/// 16× 多相插值核（同一条公式，`L = 16`；偶数相位与 8× 表逐位相同）。
#[rustfmt::skip]
const TRUE_PEAK_KERNEL_16X: [[f32; TRUE_PEAK_TAPS]; 16] = [
        [
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        ],
        [
        0.0, 4.1420284e-05, -0.00011127512, 0.00024127089, -0.00046071765, 0.00080618483, -0.0013222577, 0.002063244,
        -0.0030972573, 0.0045156213, -0.0064542517, 0.0091440035, -0.013040911, 0.019225208, -0.031037157, 0.06617744,
        0.99266165, -0.05659717, 0.027381359, -0.016766885, 0.011113482, -0.0075698015, 0.0051673604, -0.0034809883,
        0.002287162, -0.001449924, 0.0008762879, -0.0004971586, 0.0002587724, -0.00011872895, 4.399755e-05, 0.0,
        ],
        [
        0.0, 8.152421e-05, -0.0002190799, 0.0004751827, -0.00090775196, 0.0015891907, -0.0026080068, 0.0040724045,
        -0.0061187544, 0.008931006, -0.012784809, 0.018151874, -0.025972238, 0.03850026, -0.06286008, 0.13897151,
        0.9728006, -0.1047668, 0.05208859, -0.032205574, 0.021452215, -0.014655756, 0.010024599, -0.006762834,
        0.0044483184, -0.0028223635, 0.0017069085, -0.0009689487, 0.00050457544, -0.00023159875, 8.585293e-05, 0.0,
        ],
        [
        0.0, 0.00011877271, -0.0003192748, 0.00069274823, -0.001323916, 0.0023188924, -0.0038077426, 0.005950063,
        -0.00894798, 0.013075792, -0.01874738, 0.026676374, -0.038297698, 0.057096623, -0.094340816, 0.21712604,
        0.9408795, -0.14399388, 0.073409945, -0.04580705, 0.030657921, -0.0210061, 0.014396579, -0.009726065,
        0.006404266, -0.0040667728, 0.0024611556, -0.0013978778, 0.00072827376, -0.00033440633, 0.00012400499, 0.0,
        ],
        [
        0.0, 0.00015172423, -0.0004079775, 0.0008855254, -0.0016930365, 0.0029668813, -0.004874663, 0.007622801,
        -0.0114740115, 0.016786985, -0.024106693, 0.034379996, -0.04952827, 0.07428005, -0.12429153, 0.2992099,
        0.8976297, -0.17400815, 0.09078673, -0.057148006, 0.038424704, -0.026402568, 0.018129943, -0.012265322,
        0.008084789, -0.005138158, 0.0031116072, -0.0017682825, 0.00092166936, -0.00042337287, 0.00015704789, 0.0,
        ],
        [
        0.0, 0.00017908959, -0.00048171042, 0.0010459392, -0.0020005703, 0.0035075492, -0.0057664528, 0.009024,
        -0.013595748, 0.019915165, -0.02864543, 0.040947694, -0.059200272, 0.089336246, -0.15149806, 0.3836505,
        0.84403116, -0.19478323, 0.1038232, -0.06590219, 0.044508364, -0.03066746, 0.021098245, -0.014292966,
        0.009431098, -0.005998659, 0.0036350966, -0.0020668877, 0.0010777952, -0.00049527973, 0.0001837819, 0.0,
        ],
        [
        0.0, 0.00019978156, -0.00053753494, 0.0011675733, -0.0022341665, 0.003919079, -0.006446927, 0.01009643,
        -0.015225845, 0.022330316, -0.03217268, 0.046099056, -0.06689301, 0.101596765, -0.17475536, 0.46877182,
        0.78128636, -0.20652907, 0.112291165, -0.07184805, 0.048733287, -0.033669084, 0.023206016, -0.015741976,
        0.010397815, -0.006618845, 0.0040135146, -0.002283269, 0.0011911606, -0.0005475823, 0.00020325602, 0.0,
        ],
        [
        0.0, 0.00021295718, -0.000573166, 0.0012454217, -0.0023841509, 0.004184304, -0.0068874587, 0.010794519,
        -0.016294193, 0.023927009, -0.034531604, 0.04959956, -0.07224551, 0.11046439, -0.19290383, 0.5528356,
        0.71078855, -0.20967807, 0.11612923, -0.07487262, 0.050996736, -0.035325434, 0.024391612, -0.016568046,
        0.010954439, -0.0069786836, 0.004234415, -0.0024102072, 0.0012579384, -0.00057849777, 0.00021480097, 0.0,
        ],
        [
        0.0, 0.0002180515, -0.0005870637, 0.00127609, -0.002443917, 0.0042914045, -0.0070681493, 0.011086228,
        -0.01675081, 0.0246288, -0.03560598, 0.051270444, -0.07497156, 0.11543699, -0.20486532, 0.6340848,
        0.6340848, -0.20486532, 0.11543699, -0.07497156, 0.051270444, -0.03560598, 0.0246288, -0.01675081,
        0.011086228, -0.0070681493, 0.0042914045, -0.002443917, 0.00127609, -0.0005870637, 0.0002180515, 0.0,
        ],
        [
        0.0, 0.00021480097, -0.00057849777, 0.0012579384, -0.0024102072, 0.004234415, -0.0069786836, 0.010954439,
        -0.016568046, 0.024391612, -0.035325434, 0.050996736, -0.07487262, 0.11612923, -0.20967807, 0.71078855,
        0.5528356, -0.19290383, 0.11046439, -0.07224551, 0.04959956, -0.034531604, 0.023927009, -0.016294193,
        0.010794519, -0.0068874587, 0.004184304, -0.0023841509, 0.0012454217, -0.000573166, 0.00021295718, 0.0,
        ],
        [
        0.0, 0.00020325602, -0.0005475823, 0.0011911606, -0.002283269, 0.0040135146, -0.006618845, 0.010397815,
        -0.015741976, 0.023206016, -0.033669084, 0.048733287, -0.07184805, 0.112291165, -0.20652907, 0.78128636,
        0.46877182, -0.17475536, 0.101596765, -0.06689301, 0.046099056, -0.03217268, 0.022330316, -0.015225845,
        0.01009643, -0.006446927, 0.003919079, -0.0022341665, 0.0011675733, -0.00053753494, 0.00019978156, 0.0,
        ],
        [
        0.0, 0.0001837819, -0.00049527973, 0.0010777952, -0.0020668877, 0.0036350966, -0.005998659, 0.009431098,
        -0.014292966, 0.021098245, -0.03066746, 0.044508364, -0.06590219, 0.1038232, -0.19478323, 0.84403116,
        0.3836505, -0.15149806, 0.089336246, -0.059200272, 0.040947694, -0.02864543, 0.019915165, -0.013595748,
        0.009024, -0.0057664528, 0.0035075492, -0.0020005703, 0.0010459392, -0.00048171042, 0.00017908959, 0.0,
        ],
        [
        0.0, 0.00015704789, -0.00042337287, 0.00092166936, -0.0017682825, 0.0031116072, -0.005138158, 0.008084789,
        -0.012265322, 0.018129943, -0.026402568, 0.038424704, -0.057148006, 0.09078673, -0.17400815, 0.8976297,
        0.2992099, -0.12429153, 0.07428005, -0.04952827, 0.034379996, -0.024106693, 0.016786985, -0.0114740115,
        0.007622801, -0.004874663, 0.0029668813, -0.0016930365, 0.0008855254, -0.0004079775, 0.00015172423, 0.0,
        ],
        [
        0.0, 0.00012400499, -0.00033440633, 0.00072827376, -0.0013978778, 0.0024611556, -0.0040667728, 0.006404266,
        -0.009726065, 0.014396579, -0.0210061, 0.030657921, -0.04580705, 0.073409945, -0.14399388, 0.9408795,
        0.21712604, -0.094340816, 0.057096623, -0.038297698, 0.026676374, -0.01874738, 0.013075792, -0.00894798,
        0.005950063, -0.0038077426, 0.0023188924, -0.001323916, 0.00069274823, -0.0003192748, 0.00011877271, 0.0,
        ],
        [
        0.0, 8.585293e-05, -0.00023159875, 0.00050457544, -0.0009689487, 0.0017069085, -0.0028223635, 0.0044483184,
        -0.006762834, 0.010024599, -0.014655756, 0.021452215, -0.032205574, 0.05208859, -0.1047668, 0.9728006,
        0.13897151, -0.06286008, 0.03850026, -0.025972238, 0.018151874, -0.012784809, 0.008931006, -0.0061187544,
        0.0040724045, -0.0026080068, 0.0015891907, -0.00090775196, 0.0004751827, -0.0002190799, 8.152421e-05, 0.0,
        ],
        [
        0.0, 4.399755e-05, -0.00011872895, 0.0002587724, -0.0004971586, 0.0008762879, -0.001449924, 0.002287162,
        -0.0034809883, 0.0051673604, -0.0075698015, 0.011113482, -0.016766885, 0.027381359, -0.05659717, 0.99266165,
        0.06617744, -0.031037157, 0.019225208, -0.013040911, 0.0091440035, -0.0064542517, 0.0045156213, -0.0030972573,
        0.002063244, -0.0013222577, 0.00080618483, -0.00046071765, 0.00024127089, -0.00011127512, 4.1420284e-05, 0.0,
        ],
];

/// 非平凡相位的有效抽头数（首尾抽头 `0` 与 `TRUE_PEAK_TAPS - 1` 在所有非零相位中恒为 `0.0`）。
const TRUE_PEAK_ACTIVE_TAPS: usize = TRUE_PEAK_TAPS - 2;

/// 8× 多相核转置表：`[tap_offset][phase - 1]`（第 8 槽补 `0.0` 对齐 SIMD 宽度，逐位等价）。
const TRUE_PEAK_KERNEL_8X_T: [[f32; 8]; TRUE_PEAK_ACTIVE_TAPS] = {
    let mut t = [[0.0f32; 8]; TRUE_PEAK_ACTIVE_TAPS];
    let mut k = 0;
    while k < TRUE_PEAK_ACTIVE_TAPS {
        let mut p = 0;
        while p < 7 {
            t[k][p] = TRUE_PEAK_KERNEL_8X[p + 1][k + 1];
            p += 1;
        }
        k += 1;
    }
    t
};

/// 16× 多相核转置表（低 8 相位 `1..=8`）：按 8 路分组驻留寄存器，避免 16 路溢出。
const TRUE_PEAK_KERNEL_16X_LO_T: [[f32; 8]; TRUE_PEAK_ACTIVE_TAPS] = {
    let mut t = [[0.0f32; 8]; TRUE_PEAK_ACTIVE_TAPS];
    let mut k = 0;
    while k < TRUE_PEAK_ACTIVE_TAPS {
        let mut p = 0;
        while p < 8 {
            t[k][p] = TRUE_PEAK_KERNEL_16X[p + 1][k + 1];
            p += 1;
        }
        k += 1;
    }
    t
};

/// 16× 多相核转置表（高 7 相位 `9..=15`，第 8 槽补 `0.0`）。
const TRUE_PEAK_KERNEL_16X_HI_T: [[f32; 8]; TRUE_PEAK_ACTIVE_TAPS] = {
    let mut t = [[0.0f32; 8]; TRUE_PEAK_ACTIVE_TAPS];
    let mut k = 0;
    while k < TRUE_PEAK_ACTIVE_TAPS {
        let mut p = 0;
        while p < 7 {
            t[k][p] = TRUE_PEAK_KERNEL_16X[p + 9][k + 1];
            p += 1;
        }
        k += 1;
    }
    t
};

/// 计算多相核各非零相位的最大 L1 范数上界（含 1.0001× 舍入安全余量），
/// 用于精确跳过绝对不可能超过当前已知峰值的局部窗（100% 逐位等价）。
const fn max_phase_l1_bound<const N: usize>(kernel: &[[f32; TRUE_PEAK_TAPS]; N]) -> f32 {
    let mut max_l1 = 0.0f64;
    let mut p = 1;
    while p < N {
        let mut sum = 0.0f64;
        let mut k = 1;
        while k < TRUE_PEAK_TAPS - 1 {
            let v = kernel[p][k] as f64;
            sum += if v < 0.0 { -v } else { v };
            k += 1;
        }
        if sum > max_l1 {
            max_l1 = sum;
        }
        p += 1;
    }
    (max_l1 * 1.0001) as f32
}

/// 8× 多相核 L1 范数安全上界。
pub const TRUE_PEAK_L1_BOUND_8X: f32 = max_phase_l1_bound(&TRUE_PEAK_KERNEL_8X);

/// 16× 多相核 L1 范数安全上界。
pub const TRUE_PEAK_L1_BOUND_16X: f32 = max_phase_l1_bound(&TRUE_PEAK_KERNEL_16X);

/// 按过采样倍数取对应的 L1 范数安全上界（8× 或 16×）。
#[inline]
#[must_use]
pub const fn true_peak_l1_bound(phases: usize) -> f32 {
    if phases == TRUE_PEAK_PHASES {
        TRUE_PEAK_L1_BOUND_8X
    } else {
        TRUE_PEAK_L1_BOUND_16X
    }
}

/// 分块 L1 剪枝的块大小（256 帧 ≈ 5.3 ms @48 kHz）。
const TRUE_PEAK_PRUNE_CHUNK: usize = 256;

/// 仅推进环形窗（当整个块的 L1 上界严格不超过已知峰值时，免除全部多相 FIR 乘加）。
#[inline]
fn advance_window_only(window: &mut [f32; 2 * TRUE_PEAK_TAPS], head: &mut usize, samples: &[f32]) {
    let n = samples.len();
    if n == 0 {
        return;
    }
    let tail_len = n.min(TRUE_PEAK_TAPS);
    let tail = &samples[n - tail_len..];
    let mut h =
        (*head + TRUE_PEAK_TAPS - ((n - tail_len) & (TRUE_PEAK_TAPS - 1))) & (TRUE_PEAK_TAPS - 1);
    for &raw in tail {
        let sample = sanitize_sample(raw);
        window[h] = sample;
        window[h + TRUE_PEAK_TAPS] = sample;
        h = (h + TRUE_PEAK_TAPS - 1) & (TRUE_PEAK_TAPS - 1);
    }
    *head = h;
}

/// 8× 多相 FIR 块处理核心（与原逐样本循环逐位一致）。
#[inline(always)]
fn process_8x_chunk(
    window: &mut [f32; 2 * TRUE_PEAK_TAPS],
    head: &mut usize,
    samples: &[f32],
    mut block_peak: f32,
) -> f32 {
    let mut h = *head;
    for &raw in samples {
        let sample = sanitize_sample(raw);
        window[h] = sample;
        window[h + TRUE_PEAK_TAPS] = sample;
        let w: &[f32; TRUE_PEAK_TAPS] = (&window[h..h + TRUE_PEAK_TAPS])
            .try_into()
            .expect("window len == TRUE_PEAK_TAPS");
        block_peak = block_peak.max(w[TRUE_PEAK_LATENCY_SAMPLES].abs());
        let mut acc = [0.0f32; 8];
        for (kt, &s) in TRUE_PEAK_KERNEL_8X_T.iter().zip(&w[1..TRUE_PEAK_TAPS - 1]) {
            for p in 0..8 {
                acc[p] += kt[p] * s;
            }
        }
        for &v in &acc[..7] {
            let magnitude = v.abs();
            if magnitude > block_peak {
                block_peak = magnitude;
            }
        }
        h = (h + TRUE_PEAK_TAPS - 1) & (TRUE_PEAK_TAPS - 1);
    }
    *head = h;
    block_peak
}

/// 16× 多相 FIR 块处理核心（分低 8 / 高 7 两组驻留寄存器，与原逐样本循环逐位一致）。
#[inline(always)]
fn process_16x_chunk(
    window: &mut [f32; 2 * TRUE_PEAK_TAPS],
    head: &mut usize,
    samples: &[f32],
    mut block_peak: f32,
) -> f32 {
    let mut h = *head;
    for &raw in samples {
        let sample = sanitize_sample(raw);
        window[h] = sample;
        window[h + TRUE_PEAK_TAPS] = sample;
        let w: &[f32; TRUE_PEAK_TAPS] = (&window[h..h + TRUE_PEAK_TAPS])
            .try_into()
            .expect("window len == TRUE_PEAK_TAPS");
        block_peak = block_peak.max(w[TRUE_PEAK_LATENCY_SAMPLES].abs());
        let active = &w[1..TRUE_PEAK_TAPS - 1];
        let mut acc_lo = [0.0f32; 8];
        for (kt, &s) in TRUE_PEAK_KERNEL_16X_LO_T.iter().zip(active) {
            for p in 0..8 {
                acc_lo[p] += kt[p] * s;
            }
        }
        let mut acc_hi = [0.0f32; 8];
        for (kt, &s) in TRUE_PEAK_KERNEL_16X_HI_T.iter().zip(active) {
            for p in 0..8 {
                acc_hi[p] += kt[p] * s;
            }
        }
        for &v in &acc_lo {
            let magnitude = v.abs();
            if magnitude > block_peak {
                block_peak = magnitude;
            }
        }
        for &v in &acc_hi[..7] {
            let magnitude = v.abs();
            if magnitude > block_peak {
                block_peak = magnitude;
            }
        }
        h = (h + TRUE_PEAK_TAPS - 1) & (TRUE_PEAK_TAPS - 1);
    }
    *head = h;
    block_peak
}

/// 单遍无分支扫描切片的最大合法幅度（`NaN` 自然被 `>` 忽略，超界/无穷在末尾钳到 `MAX_LINEAR_MAGNITUDE`）。
#[inline]
#[must_use]
pub fn scan_max_magnitude(samples: &[f32]) -> f32 {
    let mut m = 0.0f32;
    for &s in samples {
        let a = s.abs();
        if a > m {
            m = a;
        }
    }
    m.min(MAX_LINEAR_MAGNITUDE)
}

/// 取某个过采样倍数对应的核表；只认 8× 与 16×。
const fn kernel_for(oversampling: usize) -> Option<&'static [[f32; TRUE_PEAK_TAPS]]> {
    match oversampling {
        TRUE_PEAK_PHASES => Some(&TRUE_PEAK_KERNEL_8X),
        TRUE_PEAK_PHASES_HIGH => Some(&TRUE_PEAK_KERNEL_16X),
        _ => None,
    }
}

/// 多相过采样真峰值检测器（[ARCH-UI-002] 的"真峰值"字面要求）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TruePeakDetector {
    /// 多相核（`'static` 表，按过采样倍数选）。
    kernel: &'static [[f32; TRUE_PEAK_TAPS]],
    /// 最近 [`TRUE_PEAK_TAPS`] 个样本的**环形窗**（镜像双写，`2 × 32` 槽）。
    window: [f32; 2 * TRUE_PEAK_TAPS],
    /// 环形窗写头：**最新**样本的物理下标（`0..TRUE_PEAK_TAPS`）。
    head: usize,
    /// 自上次 [`reset`](Self::reset) 以来的真峰值。
    peak: f32,
}

impl Default for TruePeakDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl TruePeakDetector {
    /// 新建默认（**8×**，历史归零）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            kernel: &TRUE_PEAK_KERNEL_8X,
            window: [0.0; 2 * TRUE_PEAK_TAPS],
            head: 0,
            peak: 0.0,
        }
    }

    /// 按过采样倍数新建；只接受 [`TRUE_PEAK_PHASES`]（8）与 [`TRUE_PEAK_PHASES_HIGH`]（16），
    #[must_use]
    pub const fn with_oversampling(oversampling: usize) -> Option<Self> {
        match kernel_for(oversampling) {
            Some(kernel) => Some(Self {
                kernel,
                window: [0.0; 2 * TRUE_PEAK_TAPS],
                head: 0,
                peak: 0.0,
            }),
            None => None,
        }
    }

    /// 本实例的过采样倍数（相位数）。
    #[must_use]
    pub const fn oversampling(&self) -> usize {
        self.kernel.len()
    }

    /// 丢弃历史与峰值（换流/关流时用）。
    pub fn reset(&mut self) {
        self.window = [0.0; 2 * TRUE_PEAK_TAPS];
        self.head = 0;
        self.peak = 0.0;
    }

    /// 本实例的延迟（基础采样率样本）。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        TRUE_PEAK_LATENCY_SAMPLES
    }

    /// 自上次 [`reset`](Self::reset) 以来的真峰值。
    #[must_use]
    pub const fn true_peak(&self) -> f32 {
        self.peak
    }

    /// 喂入一段样本，返回**本段**的真峰值（并把全局峰值并进 [`true_peak`](Self::true_peak)）。
    pub fn process(&mut self, samples: &[f32]) -> f32 {
        self.process_with_floor(samples, 0.0)
    }

    /// 仅预热环形窗而不计算多相 FIR（供分块并行真峰值检测器填充 31 样本前缀，逐位等价）。
    #[inline]
    pub fn seed_window(&mut self, prefix: &[f32]) {
        advance_window_only(&mut self.window, &mut self.head, prefix);
    }

    /// 内部批量实现：已知结果不会低于 `floor` 时，允许按多相核 L1 范数安全跳过绝对无法超越
    /// `floor.max(block_peak)` 的局部块（100% 逐位一致）。
    #[must_use]
    pub fn process_with_floor(&mut self, samples: &[f32], floor: f32) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        if self.window[..TRUE_PEAK_TAPS].iter().all(|&s| s == 0.0)
            && samples.iter().all(|&s| s == 0.0)
        {
            self.head = (self.head + TRUE_PEAK_TAPS - (samples.len() & (TRUE_PEAK_TAPS - 1)))
                & (TRUE_PEAK_TAPS - 1);
            return 0.0;
        }

        let is_8x = self.kernel.len() == TRUE_PEAK_PHASES;
        // 实时短块（≤ 256 帧）且无外部下界时直通 FIR 核心，零额外扫描开销。
        if samples.len() <= TRUE_PEAK_PRUNE_CHUNK && floor == 0.0 {
            let mut head = self.head;
            let block_peak = if is_8x {
                process_8x_chunk(&mut self.window, &mut head, samples, 0.0)
            } else {
                process_16x_chunk(&mut self.window, &mut head, samples, 0.0)
            };
            self.head = head;
            if block_peak > self.peak {
                self.peak = block_peak;
            }
            return block_peak;
        }

        let l1_bound = if is_8x {
            TRUE_PEAK_L1_BOUND_8X
        } else {
            TRUE_PEAK_L1_BOUND_16X
        };

        let mut block_peak = if samples.len() > TRUE_PEAK_PRUNE_CHUNK {
            scan_max_magnitude(&samples[..samples.len() - TRUE_PEAK_LATENCY_SAMPLES])
        } else {
            0.0
        };
        let mut skip_floor = floor.max(block_peak);

        let mut head = self.head;
        let window = &mut self.window;
        let mut hist_max = scan_max_magnitude(&window[..TRUE_PEAK_TAPS]);

        for chunk in samples.chunks(TRUE_PEAK_PRUNE_CHUNK) {
            let chunk_max = scan_max_magnitude(chunk);
            let combined_max = chunk_max.max(hist_max);
            if combined_max * l1_bound <= skip_floor {
                advance_window_only(window, &mut head, chunk);
                hist_max = chunk_max;
                continue;
            }
            block_peak = if is_8x {
                process_8x_chunk(window, &mut head, chunk, block_peak)
            } else {
                process_16x_chunk(window, &mut head, chunk, block_peak)
            };
            if block_peak > skip_floor {
                skip_floor = block_peak;
            }
            hist_max = if chunk.len() >= TRUE_PEAK_TAPS {
                chunk_max
            } else {
                combined_max
            };
        }

        self.head = head;
        if block_peak > self.peak {
            self.peak = block_peak;
        }
        block_peak
    }

    /// 与 [`Self::process`] 相同，但每 4096 样本检查一次取消令牌
    /// （T-FIX-2016184：16× 真峰值检测是离线母带/分轨导出里最贵的逐样本
    /// 环节，长音频可达数秒；取消须在块内停下而不是等整段测完）。
    /// 置位时返回 `None`（已喂入的块仍计入 [`true_peak`](Self::true_peak)，
    /// 调用方凭令牌区分“取消”与“测不出”）。分块复用 [`Self::process`]，
    /// 逐块峰值取最大与整段一次调用等价。
    pub fn process_cancellable(
        &mut self,
        samples: &[f32],
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Option<f32> {
        const CHUNK_SAMPLES: usize = 4096;
        let mut peak = 0.0f32;
        for chunk in samples.chunks(CHUNK_SAMPLES) {
            if cancel.is_some_and(|token| token.load(std::sync::atomic::Ordering::Relaxed)) {
                return None;
            }
            peak = peak.max(self.process_with_floor(chunk, peak));
        }
        Some(peak)
    }

    /// 与 [`Self::process_cancellable`] 相同，但接受一个跨分块/跨声道共享的递增峰值下界
    /// （`AtomicU32` 存非负有限 `f32::to_bits()`）。全局下界越高，越多的低/中电平块被
    /// 多相核 L1 上界安全跳过（100% 逐位一致）。
    pub fn process_cancellable_with_shared_floor(
        &mut self,
        samples: &[f32],
        shared_floor_bits: &std::sync::atomic::AtomicU32,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Option<f32> {
        const CHUNK_SAMPLES: usize = 4096;
        let mut peak = 0.0f32;
        for chunk in samples.chunks(CHUNK_SAMPLES) {
            if cancel.is_some_and(|token| token.load(std::sync::atomic::Ordering::Relaxed)) {
                return None;
            }
            let shared =
                f32::from_bits(shared_floor_bits.load(std::sync::atomic::Ordering::Relaxed));
            let floor = peak.max(shared);
            let chunk_peak = self.process_with_floor(chunk, floor);
            if chunk_peak > peak {
                peak = chunk_peak;
            }
            if chunk_peak.is_finite() && chunk_peak > shared && chunk_peak > 0.0 {
                shared_floor_bits
                    .fetch_max(chunk_peak.to_bits(), std::sync::atomic::Ordering::Relaxed);
            }
        }
        Some(peak)
    }
}
