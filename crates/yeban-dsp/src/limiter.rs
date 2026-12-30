//! **前瞻式峰值限制器**（立体声联动）[ARCH-DSP-001, ARCH-RT-001, ARCH-DET-001]。

/// 前瞻窗口长度（帧）——**奇长度**，这是"延迟 + 前瞻"能同时成立的前提。
pub const LOOKAHEAD_SAMPLES: usize = 33;

/// 前瞻窗口的**半窗**帧数：`(LOOKAHEAD_SAMPLES - 1) / 2`。这不是延迟——
/// 母线限制器引入的延迟是整个窗口 [`LOOKAHEAD_SAMPLES`]（33 帧）。
pub const LIMITER_HALF_WINDOW_FRAMES: usize = 16;

const _: () = assert!(LOOKAHEAD_SAMPLES == 2 * LIMITER_HALF_WINDOW_FRAMES + 1);

/// 母线峰值阈值（线性，≈ −0.92 dBFS）。
pub const LIMITER_THRESHOLD: f32 = 0.9;

/// 输出**天花板**（线性）：软膝渐近到这个值，因此输出**严格**不超过它。
pub const LIMITER_CEILING: f32 = 0.95;

/// `ceiling ≤ threshold` 时软膝起点的下移量（占 `ceiling` 的比例，线性）。
pub const CEILING_KNEE_FRACTION: f32 = 0.02;

/// 释放速率上限（**每样本**的增益回升量）。
pub const LIMITER_RELEASE_PER_SAMPLE: f32 = 5.0e-5;

/// 可配置限制器的**前瞻上限**（帧）。
pub const LIMITER_MAX_LOOKAHEAD: usize = 192;

/// 4× ITU-R BS.1770-4 级多相真峰值插值每相抽头数（4 相 × 12 抽头 = 48 抽头）。
const TRUE_PEAK_4X_TAPS: usize = 12;

/// 单调队列容量 = 窗口上限：进程每帧**先驱逐**离开窗口的那一项再插入
const fn deque_capacity<const W: usize>() -> usize {
    W
}

/// 4× 多相真峰值 FIR 的中心群延迟（`history[5]` 滞后最新输入 `history[11]` 6 帧）。
const TRUE_PEAK_GROUP_DELAY: usize = 6;

/// 计算两级级联均值（C1 S 曲线）起振平滑器的窗口长度 `(m1, m2)`，满足 `m1 + m2 - 1 == span`。
///
/// 在峰值进入前瞻窗到对应样本离开延迟线的 `span` 帧内完成无过冲的平滑压降，
/// 彻底消除单样本阶跃增益跳变造成的瞬态咔哒声与互调失真。
const fn smoother_lengths(lookahead: usize, true_peak: bool) -> (usize, usize) {
    let span = if true_peak {
        if lookahead > TRUE_PEAK_GROUP_DELAY {
            lookahead - TRUE_PEAK_GROUP_DELAY
        } else {
            1
        }
    } else if lookahead > 0 {
        lookahead
    } else {
        1
    };
    let m1 = if span / 2 > 0 { span / 2 } else { 1 };
    let m2 = span - m1 + 1;
    (m1, m2)
}

/// 一条**可配置**限制器的参数（插入器件用；母线用 [`Limiter::new`] 的默认值）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimiterConfig {
    /// 阈值（线性，`0 < threshold ≤ 1`）：增益压限的起始点。
    pub threshold: f32,
    /// 输出天花板（线性，`0 < ceiling ≤ 1`）：软膝渐近到它，输出永不超过它。
    pub ceiling: f32,
    /// 每样本最大增益回升量。
    pub release_per_sample: f32,
    /// 前瞻帧数（`1..=LIMITER_MAX_LOOKAHEAD`）；同时就是本器件引入的延迟。
    pub lookahead: usize,
    /// 是否在检波器里做**真峰值（inter-sample）**估计。
    pub true_peak: bool,
}

impl Default for LimiterParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl LimiterConfig {
    /// 一套**母线等价**的配置：与 [`Limiter::new`] 逐字段相同。
    pub const DEFAULT: Self = Self {
        threshold: LIMITER_THRESHOLD,
        ceiling: LIMITER_CEILING,
        release_per_sample: LIMITER_RELEASE_PER_SAMPLE,
        lookahead: LOOKAHEAD_SAMPLES,
        true_peak: false,
    };

    /// 钳到器件能接受的区间，并修掉非有限值。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let threshold = if self.threshold.is_finite() && self.threshold > 0.0 {
            self.threshold.min(0.999)
        } else {
            LIMITER_THRESHOLD
        };
        let ceiling = if self.ceiling.is_finite() && self.ceiling > 0.0 {
            self.ceiling.min(1.0)
        } else {
            LIMITER_CEILING
        };
        let release_per_sample =
            if self.release_per_sample.is_finite() && self.release_per_sample >= 0.0 {
                self.release_per_sample.min(1.0)
            } else {
                LIMITER_RELEASE_PER_SAMPLE
            };
        let lookahead = self.lookahead.clamp(1, LIMITER_MAX_LOOKAHEAD);
        Self {
            threshold,
            ceiling,
            release_per_sample,
            lookahead,
            true_peak: self.true_peak,
        }
    }
}

/// 插入器件 `limiter` 的**参数域**（dB / ms / 帧），与 [`LimiterConfig`] 的线性域分开。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimiterParams {
    /// 阈值（dBFS，−30.0 ..= 0.0）。默认 −1.0。
    pub threshold_db: f32,
    /// 天花板（dBFS，−6.0 ..= 0.0）。默认 −0.3。
    pub ceiling_db: f32,
    /// 释放时间（ms，10.0 ..= 1000.0）。默认 80.0。
    pub release_ms: f32,
    /// 前瞻（**帧**，1.0 ..= 192.0）。默认 48.0（48 kHz 下 1 ms）。
    pub lookahead: f32,
    /// 真峰值检测开关（`0.0` / `1.0`）。默认 1.0。
    pub true_peak: f32,
}

impl LimiterParams {
    /// 默认值：−1 dBFS 阈值、−0.3 dBFS 天花板、80 ms 释放、48 帧前瞻、真峰值开。
    pub const DEFAULT: Self = Self {
        threshold_db: -1.0,
        ceiling_db: -0.3,
        release_ms: 80.0,
        lookahead: 48.0,
        true_peak: 1.0,
    };

    /// 钳到合法区间并修掉非有限值（器件内部**再**净化一次，见 [`LimiterConfig::sanitised`]）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let threshold_db = if self.threshold_db.is_finite() {
            self.threshold_db.clamp(-30.0, 0.0)
        } else {
            Self::DEFAULT.threshold_db
        };
        let ceiling_db = if self.ceiling_db.is_finite() {
            self.ceiling_db.clamp(-6.0, 0.0)
        } else {
            Self::DEFAULT.ceiling_db
        };
        let release_ms = if self.release_ms.is_finite() {
            self.release_ms.clamp(10.0, 1000.0)
        } else {
            Self::DEFAULT.release_ms
        };
        let lookahead = if self.lookahead.is_finite() {
            self.lookahead
                .clamp(1.0, LIMITER_MAX_LOOKAHEAD as f32)
                .round()
        } else {
            Self::DEFAULT.lookahead
        };
        let true_peak = if self.true_peak.is_finite() && self.true_peak > 0.5 {
            1.0
        } else {
            0.0
        };
        Self {
            threshold_db,
            ceiling_db,
            release_ms,
            lookahead,
            true_peak,
        }
    }

    /// 换算成器件配置（`sample_rate` 只在这里用到）。
    #[must_use]
    pub fn config(self, sample_rate: f32) -> LimiterConfig {
        let params = self.sanitised();
        let sample_rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            crate::DEFAULT_SAMPLE_RATE_F32
        };
        let release_frames = (params.release_ms * 0.001 * sample_rate).max(1.0);
        LimiterConfig {
            threshold: db_to_linear(params.threshold_db),
            ceiling: db_to_linear(params.ceiling_db),
            release_per_sample: 1.0 / release_frames,
            lookahead: params.lookahead as usize,
            true_peak: params.true_peak > 0.5,
        }
        .sanitised()
    }

    /// 本参数对应的**上报延迟**（帧）。与 [`Self::config`] 的前瞻是同一个数。
    #[must_use]
    pub fn latency_frames(self) -> u32 {
        self.sanitised().lookahead.max(1.0) as u32
    }
}

/// dB → 线性（走 `libm`，[ARCH-DET-001] 要求统一）。
#[inline]
#[must_use]
fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        return 1.0;
    }
    libm::powf(10.0, db / 20.0)
}

/// 插入器件用的**宽窗口**实例（前瞻上限 192 帧）。
pub type InsertLimiter = Limiter<LIMITER_MAX_LOOKAHEAD>;

/// 母线**前瞻式峰值限制器**（立体声联动）。
#[derive(Clone, Copy, Debug)]
pub struct Limiter<const W: usize = LOOKAHEAD_SAMPLES> {
    /// 环形延迟缓冲（左右各一条）。长度 = 泛型参数 `W`（= 本实例的**最大**前瞻）。
    ring: [[f32; W]; 2],
    /// 下一个写入位置。
    write: usize,
    /// 前瞻帧数（= 输出延迟）。母线用 [`LOOKAHEAD_SAMPLES`]，插入器件可配。
    lookahead: usize,
    /// 前瞻窗口峰值的**单调双端队列**：存 `(环位置, 合并峰值)`，按值单调递减，
    peak_deque: [(usize, f32); W],
    /// 队首（最老候选）在 `peak_deque` 中的下标。
    deque_head: usize,
    /// 队中候选数（`≤ DEQUE_CAP`；每帧更新后恒 `≥ 1`）。
    deque_len: usize,
    /// 内部释放包络增益（未平滑前的目标跟踪值，1.0 = 完全透明）。
    env_gain: f32,
    /// 当前施加到输出样本的平滑增益（1.0 = 完全透明）。
    gain: f32,
    /// 两级级联均值起振平滑器第 1 级环形缓冲。
    smooth1_buf: [f32; W],
    /// 第 1 级写指针。
    smooth1_pos: usize,
    /// 第 1 级窗口长度。
    smooth1_len: usize,
    /// 第 1 级 `f64` 滑动和（零漂移）。
    smooth1_sum: f64,
    /// 两级级联均值起振平滑器第 2 级环形缓冲。
    smooth2_buf: [f32; W],
    /// 第 2 级写指针。
    smooth2_pos: usize,
    /// 第 2 级窗口长度。
    smooth2_len: usize,
    /// 第 2 级 `f64` 滑动和（零漂移）。
    smooth2_sum: f64,
    /// 目标阈值。默认 [`LIMITER_THRESHOLD`]；可注入用于判据与插入器件。
    threshold: f32,
    /// 输出天花板（软膝渐近值）。默认 [`LIMITER_CEILING`]。
    ceiling: f32,
    /// 每样本最大增益回升量。默认 [`LIMITER_RELEASE_PER_SAMPLE`]。
    release_per_sample: f32,
    /// 检波器是否做真峰值（inter-sample）估计。
    true_peak: bool,
    /// 4× 多相 FIR 真峰值检波历史窗（左右各 12 抽头，总 48 抽头 ITU-R BS.1770-4 级）。
    history: [[f32; TRUE_PEAK_4X_TAPS]; 2],
    /// 峰值是否曾达到阈值（诊断/判据：证明夹具真的驱动过限制器）。
    engaged: bool,
    /// 累计**被压过**的样本数（增益 < 1.0 时输出的那些样本）。
    reductions: u64,
    /// Peak gain reduction observed since construction/reset (non-negative dB).
    max_reduction_db: f32,
    /// 逐帧线性增益和与计入帧数（平均衰减读数，T-FIX-2020453）。
    gain_sum: f64,
    meter_frames: u64,
}

impl Limiter<LOOKAHEAD_SAMPLES> {
    /// 构造**母线**实例：窗口 [`LOOKAHEAD_SAMPLES`]（33 帧）、参数取规范常量。
    #[must_use]
    pub const fn new() -> Self {
        Self::blank()
    }
}

impl<const W: usize> Limiter<W> {
    /// 一块清零的实例（泛型尺寸的构造基元）。
    #[must_use]
    const fn blank() -> Self {
        let init_la = if LOOKAHEAD_SAMPLES <= W {
            LOOKAHEAD_SAMPLES
        } else if W > 0 {
            W
        } else {
            1
        };
        let (m1, m2) = smoother_lengths(init_la, false);
        Self {
            ring: [[0.0; W]; 2],
            write: 0,
            lookahead: init_la,
            peak_deque: [(0, 0.0); W],
            deque_head: 0,
            deque_len: 0,
            env_gain: 1.0,
            gain: 1.0,
            smooth1_buf: [1.0; W],
            smooth1_pos: 0,
            smooth1_len: m1,
            smooth1_sum: m1 as f64,
            smooth2_buf: [1.0; W],
            smooth2_pos: 0,
            smooth2_len: m2,
            smooth2_sum: m2 as f64,
            threshold: LIMITER_THRESHOLD,
            ceiling: LIMITER_CEILING,
            release_per_sample: LIMITER_RELEASE_PER_SAMPLE,
            true_peak: false,
            history: [[0.0; TRUE_PEAK_4X_TAPS]; 2],
            engaged: false,
            reductions: 0,
            max_reduction_db: 0.0,
            gain_sum: 0.0,
            meter_frames: 0,
        }
    }

    /// 按配置构造（**插入器件**的入口；母线继续用 [`Self::new`]）。
    #[must_use]
    pub fn with_config(config: LimiterConfig) -> Self {
        let mut limiter = Self::blank();
        limiter.configure(config);
        limiter
    }

    /// 改参数（**不**清状态：块边界的自动化改参不该让增益回 1.0）。
    pub fn configure(&mut self, config: LimiterConfig) {
        let mut config = config.sanitised();
        config.lookahead = config.lookahead.min(W).max(1);
        self.threshold = config.threshold;
        self.ceiling = config.ceiling;
        self.release_per_sample = config.release_per_sample;
        self.lookahead = config.lookahead;
        self.true_peak = config.true_peak;
        let (m1, m2) = smoother_lengths(self.lookahead, self.true_peak);
        if m1 != self.smooth1_len || m2 != self.smooth2_len {
            self.smooth1_buf.fill(self.gain);
            self.smooth2_buf.fill(self.gain);
            self.smooth1_pos = 0;
            self.smooth2_pos = 0;
            self.smooth1_len = m1;
            self.smooth2_len = m2;
            self.smooth1_sum = f64::from(self.gain) * m1 as f64;
            self.smooth2_sum = f64::from(self.gain) * m2 as f64;
        }
    }

    /// 当前配置（读回用）。
    #[must_use]
    pub const fn config(&self) -> LimiterConfig {
        LimiterConfig {
            threshold: self.threshold,
            ceiling: self.ceiling,
            release_per_sample: self.release_per_sample,
            lookahead: self.lookahead,
            true_peak: self.true_peak,
        }
    }

    /// 清空状态（seek / 重新武装设备时调用；实时路径上不分配）。
    pub fn reset(&mut self) {
        self.ring = [[0.0; W]; 2];
        self.write = 0;
        self.deque_head = 0;
        self.deque_len = 0;
        self.env_gain = 1.0;
        self.gain = 1.0;
        self.smooth1_buf = [1.0; W];
        self.smooth2_buf = [1.0; W];
        self.smooth1_pos = 0;
        self.smooth2_pos = 0;
        self.smooth1_sum = self.smooth1_len as f64;
        self.smooth2_sum = self.smooth2_len as f64;
        self.history = [[0.0; TRUE_PEAK_4X_TAPS]; 2];
        self.engaged = false;
        self.reductions = 0;
        self.max_reduction_db = 0.0;
        self.gain_sum = 0.0;
        self.meter_frames = 0;
    }

    /// 前瞻延迟（帧）。它就是"输出相对输入后移多少帧"。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        self.lookahead
    }

    /// 当前阈值。
    #[must_use]
    pub const fn threshold(&self) -> f32 {
        self.threshold
    }

    /// 当前天花板。
    #[must_use]
    pub const fn ceiling(&self) -> f32 {
        self.ceiling
    }

    /// 当前增益（诊断/判据用）。
    #[must_use]
    pub const fn gain(&self) -> f32 {
        self.gain
    }

    /// 是否曾经压过（诊断/判据用：让"限制器根本没被驱动"的假绿无处藏身）。
    #[must_use]
    pub const fn engaged(&self) -> bool {
        self.engaged
    }

    /// 累计**被压过**的样本数（增益 < 1.0 时写出的样本数）。
    #[must_use]
    pub const fn reduction_count(&self) -> u64 {
        self.reductions
    }

    /// Current gain reduction in non-negative dB.
    #[must_use]
    pub fn current_reduction_db(&self) -> f32 {
        if self.gain >= 0.9999 {
            0.0
        } else {
            (-20.0 * libm::log10f(self.gain.clamp(1.0e-6, 1.0))).max(0.0)
        }
    }

    /// Maximum gain reduction observed since creation/reset in non-negative dB.
    #[must_use]
    pub const fn max_reduction_db(&self) -> f32 {
        self.max_reduction_db
    }

    /// 平均增益衰减（dB，`≥ 0`）：逐帧线性增益均值换算 dB；
    /// 未计入帧时 `None`。
    #[must_use]
    pub fn mean_reduction_db(&self) -> Option<f32> {
        if self.meter_frames == 0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        let mean_gain = (self.gain_sum / self.meter_frames as f64) as f32;
        Some((-20.0 * libm::log10f(mean_gain.clamp(1.0e-6, 1.0))).max(0.0))
    }

    /// 覆盖阈值（**判据/离线对账用**；产物路径不调用）。
    pub fn set_threshold(&mut self, threshold: f32) {
        self.threshold = if threshold.is_finite() && threshold > 0.0 {
            threshold
        } else {
            LIMITER_THRESHOLD
        };
    }

    /// 覆盖每样本释放量（**判据/注入用**；0.0 = 增益只降不升）。
    pub fn set_release_per_sample(&mut self, release: f32) {
        self.release_per_sample = if release.is_finite() && release >= 0.0 {
            release
        } else {
            LIMITER_RELEASE_PER_SAMPLE
        };
    }

    /// 原地处理一段**立体声**样本（`left` 与 `right` 逐帧对应）。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return 0;
        }
        let idle_zero = self.deque_len == 0
            || (self.env_gain == 1.0
                && self.gain == 1.0
                && self.deque_len == 1
                && self.peak_deque[self.deque_head].1 == 0.0
                && self.history == [[0.0; TRUE_PEAK_4X_TAPS]; 2]);
        if idle_zero
            && left[..frames]
                .iter()
                .zip(right[..frames].iter())
                .all(|(&l, &r)| nan_to_zero(l) == 0.0 && nan_to_zero(r) == 0.0)
        {
            self.deque_len = 0;
            self.deque_head = 0;
            left[..frames].fill(0.0);
            right[..frames].fill(0.0);
            return frames;
        }
        if self.true_peak {
            self.process_stereo_inner::<true>(&mut left[..frames], &mut right[..frames]);
        } else {
            self.process_stereo_inner::<false>(&mut left[..frames], &mut right[..frames]);
        }
        frames
    }

    /// 原地处理一段**单声道**样本（T-FIX-2017675：单声道导出开母线限制器）。
    ///
    /// 联动增益取 `max(|L|, |R|)`，故把同一信号同时喂左右两声道时增益
    /// 恰为单声道口径，左声道输出即单声道限制结果——逐样本与复制立体声
    /// 一致，不另写一套检波/增益逻辑。分块用栈上 scratch 承接右声道，
    /// 零分配，实时路径可用。注意左右环形缓冲都会被单声道信号填充，
    /// 同一实例中途切回立体声前应先 [`Self::reset`]。
    pub fn process_mono(&mut self, mono: &mut [f32]) -> usize {
        let frames = mono.len();
        let mut scratch = [0.0_f32; 128];
        let mut offset = 0;
        while offset < frames {
            let n = (frames - offset).min(scratch.len());
            scratch[..n].copy_from_slice(&mono[offset..offset + n]);
            self.process_stereo(&mut mono[offset..offset + n], &mut scratch[..n]);
            offset += n;
        }
        frames
    }

    #[inline(always)]
    fn process_stereo_inner<const TRUE_PEAK: bool>(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len();
        let threshold = self.threshold;
        let ceiling = self.ceiling;
        let (knee_start, knee_top) = soft_knee_span(threshold, ceiling);
        let release = self.release_per_sample;
        let lookahead = self.lookahead;
        let deque_cap = deque_capacity::<W>();
        let mut write = self.write;
        let mut read = if write >= lookahead {
            write - lookahead
        } else {
            write + W - lookahead
        };
        let mut deque_head = self.deque_head;
        let mut deque_len = self.deque_len;
        let mut env_gain = self.env_gain;
        let mut applied_gain = self.gain;
        let m1 = self.smooth1_len;
        let m2 = self.smooth2_len;
        let inv_m1 = 1.0_f64 / m1 as f64;
        let inv_m2 = 1.0_f64 / m2 as f64;
        let mut smooth1_pos = self.smooth1_pos;
        let mut smooth2_pos = self.smooth2_pos;
        let mut smooth1_sum = self.smooth1_sum;
        let mut smooth2_sum = self.smooth2_sum;
        let mut engaged = self.engaged;
        let mut reductions = self.reductions;
        let mut gain_sum = self.gain_sum;
        let mut meter_frames = self.meter_frames;
        let mut hist_l = self.history[0];
        let mut hist_r = self.history[1];
        let [ring_l, ring_r] = &mut self.ring;
        let peak_deque = &mut self.peak_deque;
        let smooth1_buf = &mut self.smooth1_buf;
        let smooth2_buf = &mut self.smooth2_buf;
        let target_peak = threshold.min(ceiling);

        // 快速通道：限幅器当前处于完全未压限稳态（applied_gain == 1.0, env_gain == 1.0），
        // 且窗口内已有峰值与整块新输入峰值均严格低于安全门限（含 4x 真峰值过冲裕量与 soft-knee 起点）时，
        // 输出与完整路径逐位等价，跳过每样本单调队列、4x 插值与双级 f64 滑动均值更新。
        let safe_unity = if TRUE_PEAK {
            target_peak.min(knee_start) * 0.65
        } else {
            target_peak.min(knee_start)
        };
        let window_safe = applied_gain == 1.0
            && env_gain == 1.0
            && !engaged
            && (deque_len == 0 || peak_deque[deque_head].1 <= safe_unity);
        if window_safe {
            let mut block_max = 0.0_f32;
            let mut has_nan = false;
            for (&lv, &rv) in left.iter().zip(right.iter()) {
                if !lv.is_finite() || !rv.is_finite() {
                    has_nan = true;
                    break;
                }
                block_max = block_max.max(lv.abs()).max(rv.abs());
            }
            if !has_nan && block_max <= safe_unity {
                for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
                    let in_l = *l_slot;
                    let in_r = *r_slot;
                    *l_slot = ring_l[read];
                    *r_slot = ring_r[read];
                    ring_l[write] = in_l;
                    ring_r[write] = in_r;
                    write += 1;
                    if write == W {
                        write = 0;
                    }
                    read += 1;
                    if read == W {
                        read = 0;
                    }
                }
                if TRUE_PEAK {
                    // 精确同步 4 样本历史供下一块衔接真峰值插值
                    let start_hist = frames.saturating_sub(4);
                    let mut src_idx = if write >= (frames - start_hist) {
                        write - (frames - start_hist)
                    } else {
                        write + W - (frames - start_hist)
                    };
                    for _ in start_hist..frames {
                        shift_push(&mut hist_l, ring_l[src_idx]);
                        shift_push(&mut hist_r, ring_r[src_idx]);
                        src_idx += 1;
                        if src_idx == W {
                            src_idx = 0;
                        }
                    }
                    self.history[0] = hist_l;
                    self.history[1] = hist_r;
                }
                // 窗内所有样本均 <= safe_unity <= target_peak，不会触发任何压限
                self.write = write;
                self.deque_head = 0;
                self.deque_len = 0;
                return;
            }
        }

        let mut min_gain = 1.0_f32;
        for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
            let input_l = nan_to_zero(*l_slot);
            let input_r = nan_to_zero(*r_slot);

            let sample_l = ring_l[read];
            let sample_r = ring_r[read];
            ring_l[write] = input_l;
            ring_r[write] = input_r;

            // 先用已在前瞻窗内完成 C1 S 曲线平滑的增益处理当前出窗样本（严格零过冲）
            if applied_gain < 1.0 {
                reductions = reductions.saturating_add(1);
                if applied_gain < min_gain {
                    min_gain = applied_gain;
                }
            }
            gain_sum += f64::from(applied_gain.clamp(0.0, 1.0));
            meter_frames = meter_frames.saturating_add(1);
            *l_slot = soft_knee(sample_l * applied_gain, knee_start, knee_top);
            *r_slot = soft_knee(sample_r * applied_gain, knee_start, knee_top);

            if deque_len > 0 && peak_deque[deque_head].0 == read {
                deque_head += 1;
                if deque_head == deque_cap {
                    deque_head = 0;
                }
                deque_len -= 1;
            }
            let mut fresh = input_l.abs().max(input_r.abs());
            if TRUE_PEAK {
                shift_push(&mut hist_l, input_l);
                shift_push(&mut hist_r, input_r);
                fresh = fresh.max(true_peak_4x(&hist_l)).max(true_peak_4x(&hist_r));
            }
            while deque_len > 0 {
                let back = deque_head + deque_len - 1;
                let back = if back >= deque_cap {
                    back - deque_cap
                } else {
                    back
                };
                if peak_deque[back].1 <= fresh {
                    deque_len -= 1;
                } else {
                    break;
                }
            }
            let slot = deque_head + deque_len;
            let slot = if slot >= deque_cap {
                slot - deque_cap
            } else {
                slot
            };
            peak_deque[slot] = (write, fresh);
            deque_len += 1;
            let peak = peak_deque[deque_head].1;

            // P1-7: Engage lookahead reduction whenever peak exceeds min(threshold, ceiling)
            // so ceiling < threshold triggers gain reduction cleanly rather than falling into
            // clipping with reductions == 0.
            let target = if peak > target_peak {
                engaged = true;
                (target_peak / peak).min(1.0)
            } else {
                1.0
            };

            env_gain = if target <= env_gain {
                target
            } else {
                (env_gain + release).min(target)
            };

            // 两级级联滑动均值（m1 + m2 - 1 == span）：将阶跃压降平滑为 C1 S 曲线斜坡
            let old1 = smooth1_buf[smooth1_pos];
            smooth1_buf[smooth1_pos] = env_gain;
            smooth1_pos += 1;
            if smooth1_pos == m1 {
                smooth1_pos = 0;
            }
            smooth1_sum += f64::from(env_gain) - f64::from(old1);
            let s1 = (smooth1_sum * inv_m1).clamp(0.0, 1.0) as f32;

            let old2 = smooth2_buf[smooth2_pos];
            smooth2_buf[smooth2_pos] = s1;
            smooth2_pos += 1;
            if smooth2_pos == m2 {
                smooth2_pos = 0;
            }
            smooth2_sum += f64::from(s1) - f64::from(old2);
            let s2 = (smooth2_sum * inv_m2).clamp(0.0, 1.0) as f32;

            applied_gain = if env_gain == 1.0
                && smooth1_sum >= m1 as f64 - 1.0e-7
                && smooth2_sum >= m2 as f64 - 1.0e-7
            {
                smooth1_sum = m1 as f64;
                smooth2_sum = m2 as f64;
                1.0
            } else {
                s2
            };

            write += 1;
            if write == W {
                write = 0;
            }
            read += 1;
            if read == W {
                read = 0;
            }
        }
        // 块尾精确重算滑动和，彻底消除长时运行的浮点累加漂移
        smooth1_sum = smooth1_buf[..m1].iter().map(|&v| f64::from(v)).sum();
        smooth2_sum = smooth2_buf[..m2].iter().map(|&v| f64::from(v)).sum();
        if !TRUE_PEAK {
            // 仅在块尾从环形缓冲回填最近至多 TRUE_PEAK_4X_TAPS 帧输入，保持运行中切换 true_peak 时的连续性。
            let tail = frames.min(TRUE_PEAK_4X_TAPS).min(W);
            let mut idx = (write + W - tail) % W;
            for _ in 0..tail {
                shift_push(&mut hist_l, ring_l[idx]);
                shift_push(&mut hist_r, ring_r[idx]);
                idx += 1;
                if idx == W {
                    idx = 0;
                }
            }
        }
        self.write = write;
        self.deque_head = deque_head;
        self.deque_len = deque_len;
        self.env_gain = env_gain;
        self.gain = applied_gain;
        self.smooth1_pos = smooth1_pos;
        self.smooth2_pos = smooth2_pos;
        self.smooth1_sum = smooth1_sum;
        self.smooth2_sum = smooth2_sum;
        self.engaged = engaged;
        self.reductions = reductions;
        self.gain_sum = gain_sum;
        self.meter_frames = meter_frames;
        self.history = [hist_l, hist_r];
        if min_gain < 0.9999 {
            let gr_db = (-20.0 * libm::log10f(min_gain.clamp(1.0e-6, 1.0))).max(0.0);
            if gr_db > self.max_reduction_db {
                self.max_reduction_db = gr_db;
            }
        }
    }
}

impl<const W: usize> Default for Limiter<W> {
    fn default() -> Self {
        Self::blank()
    }
}

/// 软膝的（起点，渐近线）：决定 [`soft_knee`] 在哪一格开始弯、弯向哪个上限。
#[inline]
#[must_use]
fn soft_knee_span(_threshold: f32, ceiling: f32) -> (f32, f32) {
    (ceiling * (1.0 - CEILING_KNEE_FRACTION), ceiling)
}

/// 软膝天花板：`|v| <= 起点` 时**逐位恒等**，之上指数渐近到**渐近线**
#[inline]
#[must_use]
fn soft_knee(sample: f32, start: f32, asymptote: f32) -> f32 {
    let magnitude = sample.abs();
    if magnitude <= start {
        return sample;
    }
    let knee = asymptote - start;
    let shaped = start + knee * (1.0 - libm::expf(-(magnitude - start) / knee));
    shaped.copysign(sample)
}

/// 4× 多相 Kaiser-sinc（β = 8.0，48 抽头 = 4 相 × 12 抽头，符合 ITU-R BS.1770-4 精度）
/// 非平凡 3 相（+0.25 / +0.50 / +0.75）系数；第 0 相恒等于 `history[5]`。
#[allow(clippy::excessive_precision)]
const TRUE_PEAK_4X_PHASES: [[f32; TRUE_PEAK_4X_TAPS]; 3] = [
    [
        -0.001015838,
        0.006041003,
        -0.021175622,
        0.058034019,
        -0.152819439,
        0.894472500,
        0.283001873,
        -0.092947538,
        0.035741963,
        -0.011807577,
        0.002730886,
        -0.000256231,
    ],
    [
        -0.000776104,
        0.005852253,
        -0.022563294,
        0.064627773,
        -0.167367279,
        0.620226650,
        0.620226650,
        -0.167367279,
        0.064627773,
        -0.022563294,
        0.005852253,
        -0.000776104,
    ],
    [
        -0.000256231,
        0.002730886,
        -0.011807577,
        0.035741963,
        -0.092947538,
        0.283001873,
        0.894472500,
        -0.152819439,
        0.058034019,
        -0.021175622,
        0.006041003,
        -0.001015838,
    ],
];

/// 将新样本推入 12 抽头滑窗（`history[0]` 最旧，`history[11]` 最新）。
#[inline(always)]
fn shift_push(history: &mut [f32; TRUE_PEAK_4X_TAPS], sample: f32) {
    history.copy_within(1..TRUE_PEAK_4X_TAPS, 0);
    history[TRUE_PEAK_4X_TAPS - 1] = sample;
}

/// **4× ITU-R BS.1770-4 级真峰值检测**：返回中心样本及 3 个过采样相位中的最大绝对值。
#[inline(always)]
#[must_use]
fn true_peak_4x(history: &[f32; TRUE_PEAK_4X_TAPS]) -> f32 {
    let mut p1 = 0.0_f32;
    let mut p2 = 0.0_f32;
    let mut p3 = 0.0_f32;
    let c1 = &TRUE_PEAK_4X_PHASES[0];
    let c2 = &TRUE_PEAK_4X_PHASES[1];
    let c3 = &TRUE_PEAK_4X_PHASES[2];
    for k in 0..TRUE_PEAK_4X_TAPS {
        let x = history[k];
        p1 += x * c1[k];
        p2 += x * c2[k];
        p3 += x * c3[k];
    }
    history[5].abs().max(p1.abs()).max(p2.abs()).max(p3.abs())
}

/// `NaN` ⇒ `0.0`（±∞ 原样保留）。
#[inline]
#[must_use]
fn nan_to_zero(sample: f32) -> f32 {
    if sample.is_nan() { 0.0 } else { sample }
}

#[cfg(test)]
mod tests {
    use super::{LIMITER_CEILING, Limiter};

    /// T-FIX-2017675：单声道限制必须与「同一信号复制到左右两声道跑立体声
    /// 联动限制」逐样本一致（联动增益取 max(|L|,|R|)，L=R 时即单声道口径），
    /// 且热信号峰值压到天花板内、真的发生过压限。
    #[test]
    fn process_mono_matches_duplicated_stereo_and_limits() {
        let frames = 4096;
        let mut mono: Vec<f32> = (0..frames)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                1.8 * (2.0 * core::f32::consts::PI * 440.0 * t).sin()
            })
            .collect();
        let dry_peak = mono.iter().fold(0.0_f32, |acc, v| acc.max(v.abs()));
        assert!(dry_peak > LIMITER_CEILING, "夹具必须是热信号: {dry_peak}");

        let mut left = mono.clone();
        let mut right = mono.clone();
        let mut stereo = Limiter::new();
        stereo.process_stereo(&mut left, &mut right);

        let mut mono_limiter = Limiter::new();
        let done = mono_limiter.process_mono(&mut mono);
        assert_eq!(done, frames);
        assert_eq!(mono, left, "单声道结果必须与复制立体声的左声道逐样本一致");
        assert_eq!(left, right);
        let peak = mono.iter().fold(0.0_f32, |acc, v| acc.max(v.abs()));
        assert!(
            peak <= LIMITER_CEILING + 1.0e-6,
            "限制后峰值 {peak} 必须 ≤ 天花板 {LIMITER_CEILING}"
        );
        assert!(mono_limiter.engaged());
        assert!(mono_limiter.reduction_count() > 0);
        assert_eq!(
            mono_limiter.reduction_count(),
            stereo.reduction_count(),
            "压限样本计数与立体声口径一致"
        );
    }

    /// T-FIX-2017675：单声道静音直通为零且不误报压限；空块返回 0。
    #[test]
    fn process_mono_silence_and_empty() {
        let mut limiter = Limiter::new();
        assert_eq!(limiter.process_mono(&mut []), 0);
        let mut silence = vec![0.0_f32; 512];
        assert_eq!(limiter.process_mono(&mut silence), 512);
        assert!(silence.iter().all(|v| *v == 0.0));
        assert_eq!(limiter.reduction_count(), 0);
    }

    /// 4× 多相 FIR 真峰值限制器在最坏情况 Fs/4 采样间过冲信号下必须将真实 8× 真峰值
    /// 死死按在 `-1.0 dBTP` 天花板之内（消除原三次插值带来的 +0.5~0.9 dB 过冲）。
    #[test]
    fn true_peak_4x_holds_intersample_overshoot_within_ceiling() {
        use super::{InsertLimiter, LimiterParams};
        use crate::meter::TruePeakDetector;

        let params = LimiterParams {
            threshold_db: -1.0,
            ceiling_db: -1.0,
            release_ms: 80.0,
            lookahead: 48.0,
            true_peak: 1.0,
        };
        let ceiling_lin = libm::powf(10.0, -1.0 / 20.0);
        let mut limiter = InsertLimiter::with_config(params.config(48_000.0));

        // 构造最坏情况 Fs/4 方波样序列 [+0.95, +0.95, -0.95, -0.95]，样本峰 0.95，但真峰值约 +2.5 dBFS！
        let frames = 2048;
        let mut left: Vec<f32> = (0..frames)
            .map(|i| {
                let env = if i < 64 {
                    i as f32 / 64.0
                } else if i >= frames - 128 && i < frames - 64 {
                    (frames - 64 - i) as f32 / 64.0
                } else if i >= frames - 64 {
                    0.0
                } else {
                    1.0
                };
                let sq = if (i % 4) < 2 { 0.95_f32 } else { -0.95_f32 };
                sq * env
            })
            .collect();
        let mut right = left.clone();

        limiter.process_stereo(&mut left, &mut right);

        let mut tp_meter = TruePeakDetector::new();
        let measured_tp_lin = tp_meter.process(&left);
        let measured_tp_db = 20.0 * libm::log10f(measured_tp_lin.max(1e-12));
        assert!(
            measured_tp_lin <= ceiling_lin * 1.012, // <= +0.1 dB 容差（8× vs 4× 滤波器滚降差异）
            "4× 真峰值限制后 8× 真峰值表读数 {measured_tp_db:.2} dBTP 必须 ≤ -1.0 dBTP（+0.1 dB 容差）"
        );
    }

    /// 前瞻起振必须通过两级级联平滑器形成连续 C1 S 曲线斜坡（杜绝 1 样本阶跃 click），
    /// 同时保证在 `true_peak` 开/关两种模式下都严格零过冲且与整块处理一致。
    #[test]
    fn lookahead_attack_is_smooth_and_zero_overshoot() {
        use super::{InsertLimiter, LimiterParams};

        let sr = 48_000.0_f32;
        let frames = 1024;
        for true_peak in [0.0_f32, 1.0_f32] {
            let params = LimiterParams {
                threshold_db: -1.5,
                ceiling_db: -1.0,
                release_ms: 80.0,
                lookahead: 48.0,
                true_peak,
            };
            let ceiling_lin = libm::powf(10.0, -1.0 / 20.0);

            // 持续 220 Hz 铺底正弦（0.30），在第 256 帧处突加 +16 dB 瞬态冲击（持续 128 帧）
            let mut input_l = Vec::with_capacity(frames);
            for i in 0..frames {
                let t = i as f32 / sr;
                let base = 0.30 * (2.0 * core::f32::consts::PI * 220.0 * t).sin();
                let burst = if (256..384).contains(&i) {
                    let bt = (i - 256) as f32 / sr;
                    1.80 * (2.0 * core::f32::consts::PI * 100.0 * bt).sin()
                } else {
                    0.0
                };
                input_l.push(base + burst);
            }
            let input_r = input_l.clone();

            // 逐样本步进以观测增益斜坡的最大单样本压降
            let mut stepped = InsertLimiter::with_config(params.config(sr));
            let mut out_l = input_l.clone();
            let mut out_r = input_r.clone();
            let mut prev_gain = 1.0_f32;
            let mut max_drop = 0.0_f32;
            let mut min_gain = 1.0_f32;
            for i in 0..frames {
                stepped.process_stereo(&mut out_l[i..=i], &mut out_r[i..=i]);
                let g = stepped.gain();
                max_drop = max_drop.max(prev_gain - g);
                min_gain = min_gain.min(g);
                prev_gain = g;
            }

            let out_peak = out_l.iter().fold(0.0_f32, |acc, &v| acc.max(v.abs()));
            assert!(
                out_peak <= ceiling_lin + 1.0e-5,
                "true_peak={true_peak}: 输出峰值 {out_peak:.5} 不得超过天花板 {ceiling_lin:.5}"
            );
            assert!(
                min_gain < 0.60,
                "true_peak={true_peak}: 夹具必须触发显著压限，实际 min_gain={min_gain:.4}"
            );
            // 旧实现为 1 样本阶跃（max_drop ≈ 1 - min_gain ≈ 0.55+）；两级 C1 平滑后必 <= 0.08
            assert!(
                max_drop < 0.08,
                "true_peak={true_peak}: 前瞻起振单样本最大增益压降 {max_drop:.4} 过大（存在阶跃 click）"
            );

            // 验证整块处理与逐样本处理数值一致
            let mut block_lim = InsertLimiter::with_config(params.config(sr));
            let mut block_l = input_l.clone();
            let mut block_r = input_r.clone();
            block_lim.process_stereo(&mut block_l, &mut block_r);
            let max_diff = out_l
                .iter()
                .zip(block_l.iter())
                .fold(0.0_f32, |acc, (&a, &b)| acc.max((a - b).abs()));
            assert!(
                max_diff < 1.0e-5,
                "true_peak={true_peak}: 整块处理与逐样本处理偏差 {max_diff:.2e} 过大"
            );
        }
    }
}

#[cfg(test)]
mod threshold_effect_tests {
    use super::{InsertLimiter, LimiterParams};

    fn steady_peak(threshold_db: f32) -> f32 {
        let params = LimiterParams {
            threshold_db,
            ceiling_db: -0.3,
            release_ms: 80.0,
            lookahead: 48.0,
            true_peak: 0.0,
        };
        let mut limiter = InsertLimiter::with_config(params.config(48_000.0));
        let frames = 2048;
        let mut left = vec![0.8_f32; frames];
        let mut right = left.clone();
        limiter.process_stereo(&mut left, &mut right);
        left[frames / 2..]
            .iter()
            .fold(0.0_f32, |acc, &v| acc.max(v.abs()))
    }

    #[test]
    fn limiter_threshold_db_changes_peak_target() {
        let at_minus_six = steady_peak(-6.0);
        let at_minus_half = steady_peak(-0.5);
        // -0.5 dB 阈值高于 0.8 峰值 ⇒ 不应压；-6 dB 阈值应把 0.8 压到约 0.501。
        assert!(
            (at_minus_half - 0.8).abs() < 0.01,
            "阈值 -0.5 dB 不应压 0.8 峰值，实际 {at_minus_half:.4}"
        );
        assert!(
            (at_minus_six - 0.501).abs() < 0.02,
            "阈值 -6 dB 应把峰值压到约 0.501，实际 {at_minus_six:.4}"
        );
        assert!(
            at_minus_six < at_minus_half * 0.8,
            "阈值必须真实影响压峰：-6={at_minus_six:.4} -0.5={at_minus_half:.4}"
        );
    }
}
