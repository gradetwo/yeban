//! 周期重采样移调器：逐样本类 PSOLA 修音（P1-1，vocaledit Phase 2 第一项）。

use libm::pow;

/// 最大移调量（音分）：±1200 音分＝±一个八度。超出此值构造时拒绝。
pub const MAX_SHIFT_CENTS: f32 = 1200.0;
/// 默认前视（输出采样数）：周期边界重复跳变的确认延迟。
pub const DEFAULT_LOOKAHEAD_SAMPLES: usize = 5;
/// 前视上限（输出采样数）。
pub const MAX_LOOKAHEAD_SAMPLES: usize = 64;
/// 默认 chunk 长度（采样数）：10 ms @ 48 kHz，与 `vocal_refine` 的 hop 同口径。
pub const DEFAULT_CHUNK_SAMPLES: usize = 480;
/// 默认周期估计窗长（采样数）。
pub const DEFAULT_ESTIMATION_WINDOW_SAMPLES: usize = 2048;
/// 周期估计的最短窗长（采样数）：短于此不估计，沿用上一周期。
pub const MIN_ESTIMATION_WINDOW_SAMPLES: usize = 512;
/// 默认自相关峰值下限：低于此视为无周期（按清音处理）。
pub const DEFAULT_MIN_AUTOCORR_PEAK: f32 = 0.5;
/// 默认重锚阈值：新估计周期与网格周期相对偏差超过此值才重锚网格。
pub const DEFAULT_REANCHOR_RELATIVE_CHANGE: f32 = 0.02;
/// 默认浊音／清音过渡淡入淡出时长（秒）：5 ms。
pub const DEFAULT_TRANSITION_FADE_S: f32 = 0.005;
/// 周期估计的 F0 下限（Hz），与 `vocal_refine` 同口径。
pub const MIN_F0_HZ: f32 = 50.0;
/// 周期估计的 F0 上限（Hz），与 `vocal_refine` 同口径。
pub const MAX_F0_HZ: f32 = 1000.0;
/// 共振峰缩放因子下限（低沉/拉长声道）。
pub const MIN_FORMANT_FACTOR: f32 = 0.5;
/// 共振峰缩放因子上限（明亮/缩短声道）。
pub const MAX_FORMANT_FACTOR: f32 = 2.0;

/// 音分换算为移调比率：`ratio = 2^(cents/1200)`。
pub fn pitch_ratio_from_cents(cents: f32) -> f64 {
    pow(2.0, f64::from(cents) / 1200.0)
}

/// 移调器配置：全部阈值与开关均可配置，默认值钉死（见各字段）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PitchShiftConfig {
    /// 移调量（音分）。正值升高，负值降低。默认 `0.0`。
    pub shift_cents: f32,
    /// snap 模式：为真时移调量吸附到最近的半音（100 音分整数倍）。
    pub snap_to_semitone: bool,
    /// 是否启用共振峰保持（基于倒谱谱包络迁移，避免移调超过 ±2 半音时出现花栗鼠/怪兽失真）。
    /// 默认 `false` 保持与既有逐样本直通/漂移契约兼容；当 `formant_factor != 1.0` 时也会自动生效。
    pub preserve_formants: bool,
    /// 共振峰缩放因子，合法范围 [`MIN_FORMANT_FACTOR`]..=[`MAX_FORMANT_FACTOR`]（默认 `1.0` 保持原声道共振峰）。
    pub formant_factor: f32,
    /// 前视（输出采样数）：周期边界重复跳变的确认延迟。默认 `5`。
    pub lookahead_samples: usize,
    /// chunk 长度（采样数）：收据与浊音标志的单位。默认 `480`。
    pub chunk_samples: usize,
    /// 周期估计窗长（采样数）。默认 `2048`。
    pub estimation_window_samples: usize,
    /// 自相关峰值下限：低于此视为无周期。默认 `0.5`。
    pub min_autocorr_peak: f32,
    /// 重锚阈值（相对偏差）。默认 `0.02`。
    pub reanchor_relative_change: f32,
    /// 浊音／清音过渡淡入淡出时长（秒）。`0.0` 表示无淡入淡出。
    pub transition_fade_s: f32,
}

impl Default for PitchShiftConfig {
    fn default() -> Self {
        Self {
            shift_cents: 0.0,
            snap_to_semitone: false,
            preserve_formants: false,
            formant_factor: 1.0,
            lookahead_samples: DEFAULT_LOOKAHEAD_SAMPLES,
            chunk_samples: DEFAULT_CHUNK_SAMPLES,
            estimation_window_samples: DEFAULT_ESTIMATION_WINDOW_SAMPLES,
            min_autocorr_peak: DEFAULT_MIN_AUTOCORR_PEAK,
            reanchor_relative_change: DEFAULT_REANCHOR_RELATIVE_CHANGE,
            transition_fade_s: DEFAULT_TRANSITION_FADE_S,
        }
    }
}

impl PitchShiftConfig {
    /// 实际施加的移调量（音分）：snap 开启时吸附到最近半音。
    pub fn applied_cents(&self) -> f32 {
        if self.snap_to_semitone {
            (self.shift_cents / 100.0).round() * 100.0
        } else {
            self.shift_cents
        }
    }

    /// 校验全部字段。不合法时 panic（构造期错误，不应进入渲染）。
    pub fn validate(&self) {
        assert!(
            self.shift_cents.abs() <= MAX_SHIFT_CENTS,
            "shift_cents |{}| exceeds +/-{} cents",
            self.shift_cents,
            MAX_SHIFT_CENTS
        );
        assert!(
            self.formant_factor.is_finite()
                && (MIN_FORMANT_FACTOR..=MAX_FORMANT_FACTOR).contains(&self.formant_factor),
            "formant_factor {} must be in [{}..={}]",
            self.formant_factor,
            MIN_FORMANT_FACTOR,
            MAX_FORMANT_FACTOR
        );
        assert!(
            self.lookahead_samples <= MAX_LOOKAHEAD_SAMPLES,
            "lookahead_samples {} exceeds {}",
            self.lookahead_samples,
            MAX_LOOKAHEAD_SAMPLES
        );
        assert!(self.chunk_samples > 0, "chunk_samples must be > 0");
        assert!(
            self.estimation_window_samples >= MIN_ESTIMATION_WINDOW_SAMPLES,
            "estimation_window_samples {} is below {}",
            self.estimation_window_samples,
            MIN_ESTIMATION_WINDOW_SAMPLES
        );
        assert!(
            self.min_autocorr_peak > 0.0 && self.min_autocorr_peak < 1.0,
            "min_autocorr_peak {} must be in (0, 1)",
            self.min_autocorr_peak
        );
        assert!(
            self.reanchor_relative_change > 0.0 && self.reanchor_relative_change <= 0.5,
            "reanchor_relative_change {} must be in (0, 0.5]",
            self.reanchor_relative_change
        );
        assert!(
            self.transition_fade_s >= 0.0,
            "transition_fade_s {} must be >= 0",
            self.transition_fade_s
        );
    }
}

/// 一个 chunk 的渲染路由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkRoute {
    /// 本 chunk 走了 DSP 移调（浊音且周期已估计）。
    DspShift,
    /// 本 chunk 直通（移调量为 0、清音、或周期估计失败）。
    Passthrough,
    /// 本 chunk 走了神经声码器重合成（P0-1 路由：块内任一有声帧
    NeuralVocoder,
}

/// 一个 chunk 的收据：路由与偏差信息逐 chunk 标记。
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkReceipt {
    /// chunk 序号（从 0 起）。
    pub chunk_index: usize,
    /// 本 chunk 的路由。
    pub route: ChunkRoute,
    /// 本 chunk 实际施加的移调量（音分，snap 后）。
    pub cents_applied: f32,
    /// 本 chunk 的最大 |偏差|（音分）：移调器直用时等于
    pub max_abs_deviation_cents: f32,
    /// 检测器 valid 标志（调用方传入的浊音判定）。
    pub voiced: bool,
    /// 本 chunk 移调所用的周期（采样数）；直通 chunk 为 `None`。
    pub period_samples: Option<f32>,
    /// 本 chunk 内插入（重复）的周期数。
    pub periods_inserted: u32,
    /// 本 chunk 内删除（跳过）的周期数。
    pub periods_deleted: u32,
    /// 本 chunk 内是否启动了浊音／清音过渡淡入淡出。
    pub transition_fade: bool,
}

/// 一次 `process` 调用的完整收据。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PitchShiftReceipt {
    /// 逐 chunk 收据（顺序与输入 chunk 一致）。
    pub chunks: Vec<ChunkReceipt>,
    /// 本次调用插入（重复）的周期总数。
    pub periods_inserted: u32,
    /// 本次调用删除（跳过）的周期总数。
    pub periods_deleted: u32,
    /// 本次调用走神经声码器的 chunk 数（P0-1 路由填；移调器直用时为 0）。
    pub neural_chunks: u32,
}

/// 过渡淡入淡出的可携带快照（[`FadeState`] 的公开形态）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriftFade {
    /// 剩余淡入淡出采样数。
    pub remaining: usize,
    /// 总淡入淡出采样数。
    pub total: usize,
    /// 淡出侧是否为浊音（为真：浊音→清音；为假：清音→浊音）。
    pub from_voiced: bool,
}

/// 移调器漂移状态：一次 [`PitchShifter::process`] 调用结束时，影响
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriftState {
    /// 读指针（输入绝对坐标）：整行实例在捕获时刻的读指针位置。
    pub read_pos: f64,
    /// 捕获时刻的输出位置（输入绝对坐标）：`input_origin + 已处理输出采样数`。
    pub output_pos: usize,
    /// 读指针漂移（采样数，诊断用）：`read_pos - output_pos`，界约为一个周期。
    pub drift: f64,
    /// 当前网格周期（采样数）；`None` 表示尚未估计出周期。
    pub period: Option<f32>,
    /// 当前周期网格起点（输入绝对坐标）。
    pub period_start: f64,
    /// 下一个周期边界（输入绝对坐标）。
    pub next_boundary: f64,
    /// 当前周期已完成的发射次数。
    pub emissions_done: u32,
    /// 当前周期的计划发射次数。
    pub emissions_planned: u32,
    /// 误差扩散进位：发射次数的小数部分累计。
    pub carry: f64,
    /// 待执行的重复跳变：剩余确认采样数。
    pub pending_repeat: Option<usize>,
    /// 上一 chunk 的实际处理模式（浊音移调／直通）。
    pub prev_effective_voiced: Option<bool>,
    /// 进行中的过渡淡入淡出；切点落在静音段内时通常为 `None`。
    pub fade: Option<DriftFade>,
}

/// 滞后 `lag` 处的归一化自相关值（能量归一化，`energy` 为窗内总能量）。
fn autocorr_at(samples: &[f32], energy: f32, lag: usize) -> f32 {
    if energy <= 0.0 || lag >= samples.len() {
        return 0.0;
    }
    let n = samples.len() - lag;
    let num: f64 = samples
        .iter()
        .take(n)
        .zip(samples.iter().skip(lag))
        .map(|(a, b)| f64::from(*a) * f64::from(*b))
        .sum();
    (num / f64::from(energy)) as f32
}

/// 抛物线插值：`y1` 为峰值点，`y0`/`y2` 为左右邻点，返回峰值偏移
fn parabolic_peak(y0: f32, y1: f32, y2: f32) -> f32 {
    let denom = y0 - 2.0 * y1 + y2;
    if denom.abs() <= f32::EPSILON {
        return 0.0;
    }
    (0.5 * (y0 - y2) / denom).clamp(-1.0, 1.0)
}

/// 在已算好的自相关值上选周期：`values[i]` 对应滞后 `min_lag + i`。
fn pick_period(values: &[f32], min_lag: usize, min_peak: f32) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    let mut best_idx = 0;
    let mut best_val = values[0];
    for (i, &v) in values.iter().enumerate().skip(1) {
        if v > best_val {
            best_val = v;
            best_idx = i;
        }
    }
    if best_val < min_peak {
        return None;
    }
    let threshold = 0.9 * best_val;
    let mut chosen = best_idx;
    for i in 0..=best_idx {
        let v = values[i];
        if v < threshold {
            continue;
        }
        let left = if i == 0 {
            f32::NEG_INFINITY
        } else {
            values[i - 1]
        };
        let right = if i + 1 >= values.len() {
            f32::NEG_INFINITY
        } else {
            values[i + 1]
        };
        if v >= left && v >= right {
            chosen = i;
            break;
        }
    }
    let lag = if chosen > 0 && chosen + 1 < values.len() {
        let delta = parabolic_peak(values[chosen - 1], values[chosen], values[chosen + 1]);
        (min_lag + chosen) as f32 + delta
    } else {
        (min_lag + chosen) as f32
    };
    Some(lag)
}

/// 估计窗内信号的周期（采样数，亚采样精度），失败返回 `None`。
pub fn estimate_period(samples: &[f32], sample_rate: f32) -> Option<f32> {
    estimate_period_tracked(samples, sample_rate, DEFAULT_MIN_AUTOCORR_PEAK, None)
}

/// 基于 `realfft`（纯 `f64` 确定性实数 FFT）单次计算全部滞后自相关，并复用线程本地缓冲直接选峰，
/// 避免跟踪窗未命中时重复做两次 FFT 及每 chunk 分配临时 `Vec<f32>`。
fn pick_period_fft(
    samples: &[f32],
    energy: f32,
    tracked_range: Option<(usize, usize)>,
    min_lag: usize,
    max_lag: usize,
    min_peak: f32,
) -> Option<f32> {
    use realfft::RealFftPlanner;
    use realfft::num_complex::Complex;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    struct CachedAutocorrFft {
        r2c: Arc<dyn realfft::RealToComplex<f64>>,
        c2r: Arc<dyn realfft::ComplexToReal<f64>>,
        time: Vec<f64>,
        freq: Vec<Complex<f64>>,
        scratch: Vec<Complex<f64>>,
        values: Vec<f32>,
    }

    thread_local! {
        static PLANS: RefCell<BTreeMap<usize, CachedAutocorrFft>> = const { RefCell::new(BTreeMap::new()) };
    }

    let n = samples.len();
    let fft_len = (n.saturating_mul(2)).next_power_of_two().max(64);
    let inv_scale = 1.0 / (fft_len as f64 * f64::from(energy));
    PLANS.with(|cell| {
        let mut map = cell.borrow_mut();
        let entry = map.entry(fft_len).or_insert_with(|| {
            let mut planner = RealFftPlanner::<f64>::new();
            let r2c = planner.plan_fft_forward(fft_len);
            let c2r = planner.plan_fft_inverse(fft_len);
            let scratch_len = r2c.get_scratch_len().max(c2r.get_scratch_len());
            CachedAutocorrFft {
                time: vec![0.0_f64; fft_len],
                freq: r2c.make_output_vec(),
                scratch: vec![Complex::new(0.0, 0.0); scratch_len],
                values: Vec::with_capacity(fft_len / 2),
                r2c,
                c2r,
            }
        });
        for (dst, &src) in entry.time.iter_mut().zip(samples.iter()) {
            *dst = f64::from(src);
        }
        entry.time[samples.len()..].fill(0.0);
        entry
            .r2c
            .process_with_scratch(&mut entry.time, &mut entry.freq, &mut entry.scratch)
            .expect("realfft forward length matches plan");
        for bin in &mut entry.freq {
            bin.re = bin.norm_sqr();
            bin.im = 0.0;
        }
        entry
            .c2r
            .process_with_scratch(&mut entry.freq, &mut entry.time, &mut entry.scratch)
            .expect("realfft inverse length matches plan");

        if let Some((lo, hi)) = tracked_range {
            entry.values.clear();
            entry
                .values
                .extend((lo..=hi).map(|lag| (entry.time[lag] * inv_scale) as f32));
            if let Some(period) = pick_period(&entry.values, lo, min_peak) {
                return Some(period);
            }
        }
        entry.values.clear();
        entry
            .values
            .extend((min_lag..=max_lag).map(|lag| (entry.time[lag] * inv_scale) as f32));
        pick_period(&entry.values, min_lag, min_peak)
    })
}

/// 带跟踪提示的 [`estimate_period`]：`prev` 为上一周期估计值。
pub fn estimate_period_tracked(
    samples: &[f32],
    sample_rate: f32,
    min_peak: f32,
    prev: Option<f32>,
) -> Option<f32> {
    let n = samples.len();
    if n < MIN_ESTIMATION_WINDOW_SAMPLES || sample_rate < crate::MIN_SAMPLE_RATE {
        return None;
    }
    let min_lag = ((sample_rate / MAX_F0_HZ).round() as usize).max(1);
    let max_lag = (sample_rate / MIN_F0_HZ) as usize;
    if max_lag <= min_lag || max_lag >= n {
        return None;
    }
    let energy: f32 = samples.iter().map(|x| x * x).sum();
    if energy <= 0.0 {
        return None;
    }
    let mut tracked_fft_range: Option<(usize, usize)> = None;
    if let Some(p) = prev {
        let lo = ((p * 0.75).round() as usize).max(min_lag);
        let hi = ((p * 1.33).round() as usize).min(max_lag);
        if hi > lo {
            if hi - lo <= 16 {
                let mut buf = [0.0_f32; 17];
                let count = hi - lo + 1;
                for (i, lag) in (lo..=hi).enumerate() {
                    buf[i] = autocorr_at(samples, energy, lag);
                }
                if let Some(period) = pick_period(&buf[..count], lo, min_peak) {
                    return Some(period);
                }
            } else {
                tracked_fft_range = Some((lo, hi));
            }
        }
    }
    if max_lag - min_lag <= 16 && tracked_fft_range.is_none() {
        let mut buf = [0.0_f32; 17];
        let count = max_lag - min_lag + 1;
        for (i, lag) in (min_lag..=max_lag).enumerate() {
            buf[i] = autocorr_at(samples, energy, lag);
        }
        return pick_period(&buf[..count], min_lag, min_peak);
    }
    pick_period_fft(
        samples,
        energy,
        tracked_fft_range,
        min_lag,
        max_lag,
        min_peak,
    )
}

/// 浊音／清音过渡淡入淡出状态。
#[derive(Debug, Clone, Copy)]
struct SpliceFade {
    old_pos: f64,
    step: f64,
    done: usize,
    total: usize,
    /// 二阶切比雪夫余弦递推状态（每样本仅 1 次 FMA，替代 `libm::cosf`）。
    c_prev: f32,
    c_curr: f32,
    two_cos: f32,
}

impl SpliceFade {
    #[inline]
    fn new(old_pos: f64, step: f64, total: usize) -> Self {
        let theta = core::f32::consts::PI / (total + 1) as f32;
        let cos_t = libm::cosf(theta);
        Self {
            old_pos,
            step,
            done: 0,
            total,
            c_prev: 1.0,
            c_curr: cos_t,
            two_cos: 2.0 * cos_t,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct FadeState {
    /// 剩余淡入淡出采样数。
    remaining: usize,
    /// 总淡入淡出采样数。
    total: usize,
    /// 淡出侧是否为浊音（为真：浊音→清音；为假：清音→浊音）。
    from_voiced: bool,
}

/// 周期重采样移调器（有状态，离线限定）。
pub struct PitchShifter {
    sample_rate: f32,
    config: PitchShiftConfig,
    /// 实际施加的移调量（音分，snap 后）。
    cents_applied: f32,
    /// 移调比率 `2^(cents/1200)`。
    ratio: f64,
    /// 过渡淡入淡出长度（采样数，由 `transition_fade_s` 换算）。
    fade_samples: usize,
    /// 本实例输入在整行中的绝对起点（采样下标）；`new` 构造时为 0，
    input_origin: usize,
    /// 读指针（输入绝对坐标，连续状态，永不 snap 回写指针）。
    in_pos: f64,
    /// 当前网格周期（采样数）；`None` 表示尚未估计出周期。
    period: Option<f32>,
    /// 当前周期网格的起点（输入采样坐标）。
    period_start: f64,
    /// 下一个周期边界（输入采样坐标）。
    next_boundary: f64,
    /// 当前周期已完成的发射次数。
    emissions_done: u32,
    /// 当前周期的计划发射次数（误差扩散给出）。
    emissions_planned: u32,
    /// 误差扩散进位：发射次数的小数部分累计。
    carry: f64,
    /// 待执行的重复跳变：剩余确认采样数（`lookahead_samples` 倒数）。
    pending_repeat: Option<usize>,
    /// 上一 chunk 的实际处理模式（浊音移调／直通），用于检出模式变化。
    prev_effective_voiced: Option<bool>,
    /// 进行中的过渡淡入淡出。
    fade: Option<FadeState>,
    /// 周期重复/删除跳变后的短 OLA 交叉淡化尾（消除周期拼接咔哒声）。
    splice_fade: Option<SpliceFade>,
    /// 累计插入（重复）的周期数。
    inserted_total: u32,
    /// 累计删除（跳过）的周期数。
    deleted_total: u32,
    /// 自构造（或上次 [`PitchShifter::reset`]／[`PitchShifter::restore_drift`]）
    processed: usize,
}

impl PitchShifter {
    /// 构造移调器。`sample_rate` 须 ≥ [`crate::MIN_SAMPLE_RATE`]。
    pub fn new(sample_rate: f32, config: PitchShiftConfig) -> Self {
        config.validate();
        assert!(
            sample_rate >= crate::MIN_SAMPLE_RATE,
            "sample_rate {sample_rate} is below {}",
            crate::MIN_SAMPLE_RATE
        );
        let cents_applied = config.applied_cents();
        let ratio = pitch_ratio_from_cents(cents_applied);
        let fade_samples = (config.transition_fade_s * sample_rate).round().max(0.0) as usize;
        Self {
            sample_rate,
            config,
            cents_applied,
            ratio,
            fade_samples,
            input_origin: 0,
            in_pos: 0.0,
            period: None,
            period_start: 0.0,
            next_boundary: f64::INFINITY,
            emissions_done: 0,
            emissions_planned: 0,
            carry: 0.0,
            pending_repeat: None,
            prev_effective_voiced: None,
            fade: None,
            splice_fade: None,
            inserted_total: 0,
            deleted_total: 0,
            processed: 0,
        }
    }

    /// 实际施加的移调量（音分，snap 后）。
    pub fn applied_cents(&self) -> f32 {
        self.cents_applied
    }

    /// 改移调量（音分）：只改缓存的施加量与比率，流式状态（读指针、
    pub fn set_shift_cents(&mut self, cents: f32) {
        assert!(
            cents.abs() <= MAX_SHIFT_CENTS,
            "shift_cents |{cents}| exceeds +/-{MAX_SHIFT_CENTS} cents"
        );
        self.config.shift_cents = cents;
        self.cents_applied = self.config.applied_cents();
        self.ratio = pitch_ratio_from_cents(self.cents_applied);
    }

    /// 重置全部流式状态（读指针、周期网格、进位、淡入淡出），
    pub fn reset(&mut self) {
        self.input_origin = 0;
        self.in_pos = 0.0;
        self.period = None;
        self.period_start = 0.0;
        self.next_boundary = f64::INFINITY;
        self.emissions_done = 0;
        self.emissions_planned = 0;
        self.carry = 0.0;
        self.pending_repeat = None;
        self.prev_effective_voiced = None;
        self.fade = None;
        self.splice_fade = None;
        self.inserted_total = 0;
        self.deleted_total = 0;
        self.processed = 0;
    }

    /// 捕获漂移状态（见模块文档「漂移携带」）。
    pub fn drift_state(&self) -> DriftState {
        let output_pos = self.input_origin + self.processed;
        DriftState {
            read_pos: self.in_pos,
            output_pos,
            drift: self.in_pos - output_pos as f64,
            period: self.period,
            period_start: self.period_start,
            next_boundary: self.next_boundary,
            emissions_done: self.emissions_done,
            emissions_planned: self.emissions_planned,
            carry: self.carry,
            pending_repeat: self.pending_repeat,
            prev_effective_voiced: self.prev_effective_voiced,
            fade: self.fade.map(|f| DriftFade {
                remaining: f.remaining,
                total: f.total,
                from_voiced: f.from_voiced,
            }),
        }
    }

    /// 恢复漂移状态：把 `state`（由另一实例在另一 chunk 结束时捕获）
    pub fn restore_drift(&mut self, state: &DriftState, input_start: usize) {
        assert!(
            self.processed == 0,
            "restore_drift must be called before any process call (processed={})",
            self.processed
        );
        assert!(
            input_start <= state.output_pos,
            "restore_drift input_start {input_start} is after captured output_pos {}",
            state.output_pos
        );
        self.input_origin = input_start;
        self.in_pos = state.read_pos - (state.output_pos as f64 - input_start as f64);
        self.period = state.period;
        self.period_start = state.period_start;
        self.next_boundary = state.next_boundary;
        self.emissions_done = state.emissions_done;
        self.emissions_planned = state.emissions_planned;
        self.carry = state.carry;
        self.pending_repeat = state.pending_repeat;
        self.prev_effective_voiced = state.prev_effective_voiced;
        self.fade = state.fade.map(|f| FadeState {
            remaining: f.remaining,
            total: f.total,
            from_voiced: f.from_voiced,
        });
        self.splice_fade = None;
        self.inserted_total = 0;
        self.deleted_total = 0;
    }

    /// 移调一整段单声道音频。
    pub fn process(&mut self, input: &[f32], voiced: &[bool]) -> (Vec<f32>, PitchShiftReceipt) {
        self.process_inner(input, voiced, None)
    }

    /// 按 chunk 移调表移调一整段单声道音频（P0-1 路由用）。
    pub fn process_with_shift_schedule(
        &mut self,
        input: &[f32],
        voiced: &[bool],
        shift_cents_per_chunk: &[f32],
    ) -> (Vec<f32>, PitchShiftReceipt) {
        self.process_inner(input, voiced, Some(shift_cents_per_chunk))
    }

    fn process_inner(
        &mut self,
        input: &[f32],
        voiced: &[bool],
        schedule: Option<&[f32]>,
    ) -> (Vec<f32>, PitchShiftReceipt) {
        let base_shift_cents = self.config.shift_cents;
        let n = input.len();
        self.processed += n;
        let mut output = Vec::with_capacity(n);
        let mut receipt = PitchShiftReceipt::default();
        if n == 0 {
            return (output, receipt);
        }
        let chunk = self.config.chunk_samples.max(1);
        let n_chunks = n.div_ceil(chunk);
        let all_zero = match schedule {
            None => self.cents_applied.abs() < f32::EPSILON,
            Some(shifts) => {
                let mut zero = true;
                for c in shifts {
                    if c.abs() >= f32::EPSILON {
                        zero = false;
                        break;
                    }
                }
                zero
            }
        };
        if all_zero {
            output.extend_from_slice(input);
            self.in_pos += n as f64;
            for c in 0..n_chunks {
                receipt.chunks.push(ChunkReceipt {
                    chunk_index: c,
                    route: ChunkRoute::Passthrough,
                    cents_applied: 0.0,
                    max_abs_deviation_cents: 0.0,
                    voiced: voiced.get(c).copied().unwrap_or(false),
                    period_samples: None,
                    periods_inserted: 0,
                    periods_deleted: 0,
                    transition_fade: false,
                });
            }
            if (self.config.formant_factor - 1.0).abs() > f32::EPSILON {
                apply_formant_preservation(
                    input,
                    &mut output,
                    voiced,
                    chunk,
                    self.sample_rate,
                    self.config.formant_factor,
                );
            }
            return (output, receipt);
        }
        for c in 0..n_chunks {
            let start = c * chunk;
            let end = (start + chunk).min(n);
            let detector_voiced = voiced.get(c).copied().unwrap_or(false);
            if let Some(shifts) = schedule {
                let shift = shifts.get(c).copied().unwrap_or(0.0);
                self.set_shift_cents(shift);
            }
            if self.pending_repeat.take().is_some() {
                self.execute_repeat();
            }
            let ins_before = self.inserted_total;
            let del_before = self.deleted_total;
            let rel_pos = self.in_pos - self.input_origin as f64;
            let win_start = (rel_pos.floor() as usize).min(n.saturating_sub(1));
            let win_end = (win_start + self.config.estimation_window_samples).min(n);
            if detector_voiced
                && win_end - win_start >= MIN_ESTIMATION_WINDOW_SAMPLES
                && let Some(p) = estimate_period_tracked(
                    &input[win_start..win_end],
                    self.sample_rate,
                    self.config.min_autocorr_peak,
                    self.period,
                )
            {
                let need_anchor = match self.period {
                    None => true,
                    Some(grid) => (p - grid).abs() / grid > self.config.reanchor_relative_change,
                } || self.prev_effective_voiced != Some(true);
                if need_anchor {
                    self.reanchor(p);
                }
            }
            let effective_voiced = detector_voiced && self.period.is_some();
            let period_used = if effective_voiced { self.period } else { None };
            let mut transition = false;
            if self.fade.is_none()
                && let Some(prev) = self.prev_effective_voiced
                && prev != effective_voiced
                && self.fade_samples > 0
            {
                self.fade = Some(FadeState {
                    remaining: self.fade_samples,
                    total: self.fade_samples,
                    from_voiced: prev,
                });
                transition = true;
            }
            for idx in start..end {
                let pass = input[idx];
                let shifted = if effective_voiced || matches!(self.fade, Some(f) if f.from_voiced) {
                    self.shifted_sample(input)
                } else {
                    self.in_pos += 1.0;
                    pass
                };
                let out = match self.fade {
                    Some(mut fade) => {
                        let w = 1.0 - (fade.remaining as f32 / fade.total as f32);
                        let (a, b) = if fade.from_voiced {
                            (shifted, pass)
                        } else {
                            (pass, shifted)
                        };
                        let mixed = (1.0 - w) * a + w * b;
                        fade.remaining -= 1;
                        if fade.remaining == 0 {
                            self.fade = None;
                        } else {
                            self.fade = Some(fade);
                        }
                        mixed
                    }
                    None => {
                        if effective_voiced {
                            shifted
                        } else {
                            pass
                        }
                    }
                };
                output.push(out);
            }
            self.prev_effective_voiced = Some(effective_voiced);
            receipt.chunks.push(ChunkReceipt {
                chunk_index: c,
                route: if effective_voiced {
                    ChunkRoute::DspShift
                } else {
                    ChunkRoute::Passthrough
                },
                cents_applied: self.cents_applied,
                max_abs_deviation_cents: self.cents_applied.abs(),
                voiced: detector_voiced,
                period_samples: period_used,
                periods_inserted: self.inserted_total - ins_before,
                periods_deleted: self.deleted_total - del_before,
                transition_fade: transition,
            });
        }
        receipt.periods_inserted = self.inserted_total;
        receipt.periods_deleted = self.deleted_total;
        if schedule.is_some() {
            self.set_shift_cents(base_shift_cents);
        }
        let need_formant = self.config.preserve_formants
            || (self.config.formant_factor - 1.0).abs() > f32::EPSILON;
        if need_formant && output.len() == input.len() {
            apply_formant_preservation(
                input,
                &mut output,
                voiced,
                chunk,
                self.sample_rate,
                self.config.formant_factor,
            );
        }
        (output, receipt)
    }

    /// 在当前读指针处读一个采样（4 点 Catmull-Rom 三次插值；整数位置精确返回原值）。
    fn read_at(input: &[f32], pos: f64) -> f32 {
        if input.is_empty() {
            return 0.0;
        }
        if pos <= 0.0 {
            return input[0];
        }
        let last = input.len() - 1;
        let i = pos.floor() as usize;
        if i >= last {
            return input[last];
        }
        let t = (pos - i as f64) as f32;
        if t <= 0.0 {
            return input[i];
        }
        crate::math::hermite4(
            input[i.saturating_sub(1)],
            input[i],
            input[i + 1],
            input[(i + 2).min(last)],
            t,
        )
    }

    /// 按当前模式产生一个移调采样：读指针前进 `ratio`，越过周期边界
    fn shifted_sample(&mut self, input: &[f32]) -> f32 {
        if self.period.is_none() {
            self.splice_fade = None;
            let out = Self::read_at(input, self.in_pos - self.input_origin as f64);
            self.in_pos += 1.0;
            return out;
        }
        if let Some(countdown) = self.pending_repeat.take() {
            if countdown == 0 {
                self.execute_repeat();
            } else {
                self.pending_repeat = Some(countdown);
            }
        }
        let new_sample = Self::read_at(input, self.in_pos - self.input_origin as f64);
        let out = if let Some(mut sf) = self.splice_fade.take() {
            let old_sample = Self::read_at(input, sf.old_pos - self.input_origin as f64);
            let w = 0.5 * (1.0 - sf.c_curr);
            let next_c = sf.two_cos.mul_add(sf.c_curr, -sf.c_prev);
            sf.c_prev = sf.c_curr;
            sf.c_curr = next_c;
            sf.old_pos += sf.step;
            sf.done += 1;
            if sf.done < sf.total {
                self.splice_fade = Some(sf);
            }
            old_sample * (1.0 - w) + new_sample * w
        } else {
            new_sample
        };
        self.in_pos += self.ratio;
        if let Some(countdown) = self.pending_repeat.take() {
            self.pending_repeat = Some(countdown.saturating_sub(1));
        } else if self.in_pos >= self.next_boundary {
            self.emissions_done += 1;
            if self.emissions_done < self.emissions_planned {
                self.pending_repeat = Some(self.config.lookahead_samples);
            } else {
                self.advance_period();
            }
        }
        out
    }

    /// 执行一个已确认的重复跳变：读指针后退一个整周期（重读该周期），并启动短 Hann OLA 淡化。
    fn execute_repeat(&mut self) {
        if let Some(p) = self.period {
            let old_pos = self.in_pos;
            self.in_pos -= f64::from(p);
            self.inserted_total += 1;
            let total = ((p * 0.25).round() as usize).clamp(8, 64);
            self.splice_fade = Some(SpliceFade::new(old_pos, self.ratio, total));
        }
    }

    /// 误差扩散：为下一个周期计划发射次数（`ratio` 的整数部分＋
    fn plan_next_period(&mut self) {
        let target = self.ratio + self.carry;
        let planned = target.floor().max(0.0) as u32;
        self.carry = target - f64::from(planned);
        self.emissions_planned = planned;
    }

    /// 网格前进一个周期：计划下一周期；计划为 0 的周期立即跳过
    fn advance_period(&mut self) {
        let Some(p) = self.period else {
            return;
        };
        let period = f64::from(p);
        self.period_start = self.next_boundary;
        self.next_boundary += period;
        self.emissions_done = 0;
        self.plan_next_period();
        while self.emissions_planned == 0 {
            self.skip_one_period();
        }
    }

    /// 跳过一个整周期（删除）：读指针前进一个周期，网格同步前进，并启动短 Hann OLA 淡化。
    fn skip_one_period(&mut self) {
        let Some(p) = self.period else {
            return;
        };
        let period = f64::from(p);
        if self.splice_fade.is_none() {
            let total = ((p * 0.25).round() as usize).clamp(8, 64);
            self.splice_fade = Some(SpliceFade::new(self.in_pos, self.ratio, total));
        }
        self.in_pos += period;
        self.deleted_total += 1;
        self.period_start = self.next_boundary;
        self.next_boundary += period;
        self.emissions_done = 0;
        self.plan_next_period();
    }

    /// 在当前读指针处重锚周期网格（新周期、模式恢复、或偏差超阈）。
    fn reanchor(&mut self, period: f32) {
        self.period = Some(period);
        self.period_start = self.in_pos;
        self.next_boundary = self.in_pos + f64::from(period);
        self.emissions_done = 0;
        self.plan_next_period();
        while self.emissions_planned == 0 {
            self.skip_one_period();
        }
    }
}

/// 基于 75% 重叠 Hann-STFT 与实倒谱低通提升（liftering）的零相位谱包络迁移：
/// 保留 PSOLA 移调后的基频与谐波相位，同时把声道共振峰包络恢复至原始输入（并按 `formant_factor` 缩放）。
fn apply_formant_preservation(
    input: &[f32],
    shifted: &mut [f32],
    voiced: &[bool],
    chunk_samples: usize,
    sample_rate: f32,
    formant_factor: f32,
) {
    use core::f64::consts::PI;
    use realfft::num_complex::Complex;
    use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
    use std::sync::{Arc, OnceLock};

    let n = input.len();
    if n < 64 {
        return;
    }

    const FFT_LEN: usize = 1024;
    const HOP: usize = 256;
    const BINS: usize = FFT_LEN / 2 + 1;
    // 24 dB 上下限避免静音频带底噪被过度放大。
    const MAX_LOG_GAIN: f64 = 24.0 * core::f64::consts::LN_10 / 20.0;
    const LOG_EPS: f64 = 1e-6;
    const COLA_NORM: f64 = 1.5; // 75% 重叠 Hann^2 的恒定重叠相加增益
    const HI_TAPER_START: usize = ((BINS as f64) * 0.78) as usize;
    const HI_TAPER_END: usize = ((BINS as f64) * 0.92) as usize;

    struct FormantStftTables {
        r2c: Arc<dyn RealToComplex<f64>>,
        c2r: Arc<dyn ComplexToReal<f64>>,
        window: [f64; FFT_LEN],
        hi_blend: [f64; BINS],
    }

    static TABLES: OnceLock<FormantStftTables> = OnceLock::new();
    let tables = TABLES.get_or_init(|| {
        let mut planner = RealFftPlanner::<f64>::new();
        let r2c = planner.plan_fft_forward(FFT_LEN);
        let c2r = planner.plan_fft_inverse(FFT_LEN);
        let mut window = [0.0_f64; FFT_LEN];
        for (i, w) in window.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - libm::cos(2.0 * PI * i as f64 / FFT_LEN as f64));
        }
        let mut hi_blend = [0.0_f64; BINS];
        for (k, slot) in hi_blend.iter_mut().enumerate() {
            *slot = if k <= HI_TAPER_START {
                1.0
            } else if k >= HI_TAPER_END {
                0.0
            } else {
                let t = (k - HI_TAPER_START) as f64 / (HI_TAPER_END - HI_TAPER_START) as f64;
                0.5 * (1.0 + libm::cos(PI * t))
            };
        }
        FormantStftTables {
            r2c,
            c2r,
            window,
            hi_blend,
        }
    });

    let r2c = &tables.r2c;
    let c2r = &tables.c2r;
    let window = &tables.window;
    let hi_blend = &tables.hi_blend;
    let scratch_len = r2c.get_scratch_len().max(c2r.get_scratch_len());

    // 倒谱低通截止：约 1.4 ms（48 kHz 下约 67 采样），滤除基频谐波细纹、保留声道共振峰包络。
    let q_cut = ((f64::from(sample_rate) * 0.0014).round() as usize).clamp(16, FFT_LEN / 4);
    let q_taper_start = (q_cut * 3) / 4;
    let mut lifter = vec![0.0_f64; FFT_LEN];
    lifter[0] = 1.0;
    for q in 1..q_cut {
        let w = if q < q_taper_start {
            1.0
        } else {
            let t = (q - q_taper_start) as f64 / (q_cut - q_taper_start).max(1) as f64;
            0.5 * (1.0 + libm::cos(PI * t))
        };
        lifter[q] = w;
        lifter[FFT_LEN - q] = w;
    }

    let inv_fft = 1.0 / FFT_LEN as f64;
    let factor = f64::from(formant_factor);
    let unit_formant = (factor - 1.0).abs() <= 1e-6;
    let log_eps_sq = LOG_EPS * LOG_EPS;
    let mut src_map = [(0usize, 0usize, 0.0_f64); BINS];
    if !unit_formant {
        for (k, slot) in src_map.iter_mut().enumerate().take(HI_TAPER_END).skip(1) {
            let src_k = (k as f64 / factor).clamp(0.0, (BINS - 1) as f64);
            let k0 = src_k.floor() as usize;
            let k1 = (k0 + 1).min(BINS - 1);
            let frac = src_k - k0 as f64;
            *slot = (k0, k1, frac);
        }
    }

    let extract_env = |spec: &[Complex<f64>],
                       log_spec: &mut [Complex<f64>],
                       cepstrum: &mut [f64],
                       env_out: &mut [f64],
                       scratch: &mut [Complex<f64>]| {
        for (dst, s) in log_spec.iter_mut().zip(spec.iter()) {
            let mag_sq = s.re * s.re + s.im * s.im;
            *dst = Complex::new(0.5 * libm::log(mag_sq + log_eps_sq), 0.0);
        }
        c2r.process_with_scratch(log_spec, cepstrum, scratch)
            .expect("realfft inverse length matches plan");
        for (c, &l) in cepstrum.iter_mut().zip(lifter.iter()) {
            *c = *c * inv_fft * l;
        }
        r2c.process_with_scratch(cepstrum, log_spec, scratch)
            .expect("realfft forward length matches plan");
        for (dst, s) in env_out.iter_mut().zip(log_spec.iter()) {
            *dst = s.re;
        }
    };

    let first_frame: isize = -(FFT_LEN as isize) + HOP as isize;
    let total_frames =
        ((n as isize - first_frame + HOP as isize - 1) / HOP as isize).max(0) as usize;
    let chunk_frames = 64usize;

    let process_chunk = |f_start: usize, count: usize| -> (usize, Vec<f64>, Vec<f64>) {
        let lo_bound = (first_frame + (f_start * HOP) as isize).max(0) as usize;
        let hi_bound = (first_frame + ((f_start + count - 1) * HOP + FFT_LEN) as isize)
            .clamp(lo_bound as isize, n as isize) as usize;
        let local_len = hi_bound.saturating_sub(lo_bound);
        let mut local_out = vec![0.0_f64; local_len];
        let mut local_wt = vec![0.0_f64; local_len];
        let mut scratch = vec![Complex::new(0.0_f64, 0.0_f64); scratch_len];
        let mut time_buf = vec![0.0_f64; FFT_LEN];
        let mut spec_x = r2c.make_output_vec();
        let mut spec_y = r2c.make_output_vec();
        let mut log_spec = r2c.make_output_vec();
        let mut cepstrum = vec![0.0_f64; FFT_LEN];
        let mut env_x = vec![0.0_f64; BINS];
        let mut env_y = vec![0.0_f64; BINS];

        for local in 0..count {
            let frame_start = first_frame + ((f_start + local) * HOP) as isize;
            let center = (frame_start + (FFT_LEN / 2) as isize).clamp(0, (n - 1) as isize) as usize;
            let chunk_idx = center / chunk_samples.max(1);
            let is_voiced = voiced.get(chunk_idx).copied().unwrap_or(false);

            let lo = (-frame_start).max(0) as usize;
            let hi = (n as isize - frame_start).clamp(0, FFT_LEN as isize) as usize;
            let base_u = (frame_start + lo as isize) as usize;
            let loc_u = base_u - lo_bound;
            let span = hi - lo;

            time_buf[..lo].fill(0.0);
            time_buf[hi..FFT_LEN].fill(0.0);
            let mut energy_y = 0.0_f64;
            for ((dst, &w), &s) in time_buf[lo..hi]
                .iter_mut()
                .zip(&window[lo..hi])
                .zip(&shifted[base_u..base_u + span])
            {
                let ws = f64::from(s) * w;
                energy_y += ws * ws;
                *dst = ws;
            }

            if !is_voiced || energy_y < 1e-10 {
                for (((out_slot, wt_slot), &s), &w) in local_out[loc_u..loc_u + span]
                    .iter_mut()
                    .zip(&mut local_wt[loc_u..loc_u + span])
                    .zip(&shifted[base_u..base_u + span])
                    .zip(&window[lo..hi])
                {
                    *out_slot += f64::from(s) * w * w;
                    *wt_slot += w * w;
                }
                continue;
            }

            r2c.process_with_scratch(&mut time_buf, &mut spec_y, &mut scratch)
                .expect("realfft forward length matches plan");

            time_buf[..lo].fill(0.0);
            time_buf[hi..FFT_LEN].fill(0.0);
            for ((dst, &w), &s) in time_buf[lo..hi]
                .iter_mut()
                .zip(&window[lo..hi])
                .zip(&input[base_u..base_u + span])
            {
                *dst = f64::from(s) * w;
            }
            r2c.process_with_scratch(&mut time_buf, &mut spec_x, &mut scratch)
                .expect("realfft forward length matches plan");

            spec_y[0].im = 0.0;
            spec_y[BINS - 1].im = 0.0;
            // Measure pre-formant Parseval frame energy so cepstral valley bias under
            // pitch shifting cannot inject +/-5 dB loudness jumps.
            let mut pre_pwr =
                spec_y[0].re * spec_y[0].re + spec_y[BINS - 1].re * spec_y[BINS - 1].re;
            for s in &spec_y[1..BINS - 1] {
                pre_pwr += 2.0 * (s.re * s.re + s.im * s.im);
            }
            if unit_formant {
                // Linearity of cepstral liftering: L(log|X|) - L(log|Y|) == L(log(|X|/|Y|)).
                for ((dst, sx), sy) in log_spec.iter_mut().zip(spec_x.iter()).zip(spec_y.iter()) {
                    let num = sx.re * sx.re + sx.im * sx.im + log_eps_sq;
                    let den = sy.re * sy.re + sy.im * sy.im + log_eps_sq;
                    *dst = Complex::new(0.5 * libm::log(num / den), 0.0);
                }
                c2r.process_with_scratch(&mut log_spec, &mut cepstrum, &mut scratch)
                    .expect("realfft inverse length matches plan");
                for (c, &l) in cepstrum.iter_mut().zip(lifter.iter()) {
                    *c = *c * inv_fft * l;
                }
                r2c.process_with_scratch(&mut cepstrum, &mut log_spec, &mut scratch)
                    .expect("realfft forward length matches plan");
                for k in 1..HI_TAPER_END {
                    let diff = (log_spec[k].re * hi_blend[k]).clamp(-MAX_LOG_GAIN, MAX_LOG_GAIN);
                    let gain = libm::exp(diff);
                    spec_y[k].re *= gain;
                    spec_y[k].im *= gain;
                }
            } else {
                extract_env(
                    &spec_x,
                    &mut log_spec,
                    &mut cepstrum,
                    &mut env_x,
                    &mut scratch,
                );
                extract_env(
                    &spec_y,
                    &mut log_spec,
                    &mut cepstrum,
                    &mut env_y,
                    &mut scratch,
                );
                for k in 1..HI_TAPER_END {
                    let (k0, k1, frac) = src_map[k];
                    let target_env = env_x[k0] * (1.0 - frac) + env_x[k1] * frac;
                    let diff =
                        ((target_env - env_y[k]) * hi_blend[k]).clamp(-MAX_LOG_GAIN, MAX_LOG_GAIN);
                    let gain = libm::exp(diff);
                    spec_y[k].re *= gain;
                    spec_y[k].im *= gain;
                }
            }

            let mut post_pwr =
                spec_y[0].re * spec_y[0].re + spec_y[BINS - 1].re * spec_y[BINS - 1].re;
            for s in &spec_y[1..BINS - 1] {
                post_pwr += 2.0 * (s.re * s.re + s.im * s.im);
            }
            if pre_pwr > 1e-18 && post_pwr > 1e-18 {
                let rms_norm = libm::sqrt(pre_pwr / post_pwr).clamp(0.25, 4.0);
                for s in &mut spec_y {
                    s.re *= rms_norm;
                    s.im *= rms_norm;
                }
            }

            c2r.process_with_scratch(&mut spec_y, &mut time_buf, &mut scratch)
                .expect("realfft inverse length matches plan");

            for (((out_slot, wt_slot), &t), &w) in local_out[loc_u..loc_u + span]
                .iter_mut()
                .zip(&mut local_wt[loc_u..loc_u + span])
                .zip(&time_buf[lo..hi])
                .zip(&window[lo..hi])
            {
                *out_slot += t * inv_fft * w;
                *wt_slot += w * w;
            }
        }
        (lo_bound, local_out, local_wt)
    };

    let mut out_acc = vec![0.0_f64; n];
    let mut weight_acc = vec![0.0_f64; n];
    let num_chunks = total_frames.div_ceil(chunk_frames);
    if num_chunks <= 1 {
        let (lo, lo_out, lo_wt) = process_chunk(0, total_frames);
        for i in 0..lo_out.len() {
            out_acc[lo + i] += lo_out[i];
            weight_acc[lo + i] += lo_wt[i];
        }
    } else {
        use rayon::prelude::*;
        let partials: Vec<(usize, Vec<f64>, Vec<f64>)> = (0..num_chunks)
            .into_par_iter()
            .map(|c_idx| {
                let f_start = c_idx * chunk_frames;
                let count = (total_frames - f_start).min(chunk_frames);
                process_chunk(f_start, count)
            })
            .collect();
        for (lo, lo_out, lo_wt) in partials {
            for i in 0..lo_out.len() {
                out_acc[lo + i] += lo_out[i];
                weight_acc[lo + i] += lo_wt[i];
            }
        }
    }

    // 归一化输出并施加 -0.1 dBFS 峰值保护（极少触发，仅防极端共振峰增益叠加削波）。
    let mut peak = 0.0_f64;
    for i in 0..n {
        let norm = if weight_acc[i] > 1e-6 {
            weight_acc[i]
        } else {
            COLA_NORM
        };
        let v = out_acc[i] / norm;
        out_acc[i] = v;
        peak = peak.max(v.abs());
    }
    let ceiling = 0.988_553_1_f64;
    let scale = if peak > ceiling { ceiling / peak } else { 1.0 };
    for (dst, &v) in shifted.iter_mut().zip(out_acc.iter()) {
        *dst = (v * scale) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::f64::consts::PI;

    /// 构造一个带清晰双共振峰（700 Hz 与 1200 Hz）的合成元音，基频 `f0_hz`。
    fn synth_vowel(sr: f32, duration_s: f32, f0_hz: f32) -> Vec<f32> {
        let n = (sr * duration_s) as usize;
        let mut out = vec![0.0_f32; n];
        // 两个二阶共振峰滤波器（700 Hz Q=6, 1200 Hz Q=8）串联叠加
        let biquad_bp = |fc: f64, q: f64| {
            let w0 = 2.0 * PI * fc / f64::from(sr);
            let alpha = libm::sin(w0) / (2.0 * q);
            let cos_w0 = libm::cos(w0);
            let a0 = 1.0 + alpha;
            (
                alpha / a0,
                -alpha / a0,
                -2.0 * cos_w0 / a0,
                (1.0 - alpha) / a0,
            )
        };
        let (b0a, b2a, a1a, a2a) = biquad_bp(700.0, 6.0);
        let (b0b, b2b, a1b, a2b) = biquad_bp(1200.0, 8.0);
        let (mut x1a, mut x2a, mut y1a, mut y2a) = (0.0, 0.0, 0.0, 0.0);
        let (mut x1b, mut x2b, mut y1b, mut y2b) = (0.0, 0.0, 0.0, 0.0);
        let mut phase = 0.0_f64;
        let dp = f64::from(f0_hz) / f64::from(sr);
        for s in &mut out {
            let saw = 2.0 * phase - 1.0;
            phase = (phase + dp) % 1.0;
            let ya = b0a * saw + b2a * x2a - a1a * y1a - a2a * y2a;
            x2a = x1a;
            x1a = saw;
            y2a = y1a;
            y1a = ya;
            let yb = b0b * saw + b2b * x2b - a1b * y1b - a2b * y2b;
            x2b = x1b;
            x1b = saw;
            y2b = y1b;
            y1b = yb;
            *s = ((ya * 1.4 + yb * 1.0) * 0.45) as f32;
        }
        out
    }

    /// 计算信号在稳态中段的频谱质心（Hz）。
    fn spectral_centroid_hz(samples: &[f32], sr: f32) -> f64 {
        use realfft::RealFftPlanner;
        let fft_len = 4096;
        let start = samples.len() / 2 - fft_len / 2;
        let mut planner = RealFftPlanner::<f64>::new();
        let r2c = planner.plan_fft_forward(fft_len);
        let mut buf: Vec<f64> = samples[start..start + fft_len]
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let w = 0.5 * (1.0 - libm::cos(2.0 * PI * i as f64 / fft_len as f64));
                f64::from(s) * w
            })
            .collect();
        let mut spec = r2c.make_output_vec();
        r2c.process(&mut buf, &mut spec).unwrap();
        let mut num = 0.0;
        let mut den = 0.0;
        for (k, bin) in spec.iter().enumerate().skip(1) {
            let mag = (bin.re * bin.re + bin.im * bin.im).sqrt();
            let hz = k as f64 * f64::from(sr) / fft_len as f64;
            num += hz * mag;
            den += mag;
        }
        num / den.max(1e-12)
    }

    #[test]
    fn formant_preservation_keeps_vowel_centroid_close_to_original() {
        let sr = 48_000.0;
        let input = synth_vowel(sr, 0.8, 150.0);
        let chunks = input.len().div_ceil(DEFAULT_CHUNK_SAMPLES);
        let voiced = vec![true; chunks];

        let orig_centroid = spectral_centroid_hz(&input, sr);

        let mut raw_shifter = PitchShifter::new(
            sr,
            PitchShiftConfig {
                shift_cents: 500.0,
                preserve_formants: false,
                ..PitchShiftConfig::default()
            },
        );
        let (raw_out, _) = raw_shifter.process(&input, &voiced);
        let raw_centroid = spectral_centroid_hz(&raw_out, sr);

        let mut kept_shifter = PitchShifter::new(
            sr,
            PitchShiftConfig {
                shift_cents: 500.0,
                preserve_formants: true,
                formant_factor: 1.0,
                ..PitchShiftConfig::default()
            },
        );
        let (kept_out, _) = kept_shifter.process(&input, &voiced);
        let kept_centroid = spectral_centroid_hz(&kept_out, sr);

        // 不保持共振峰时，+500c（约 1.335x）会把质心大幅拉高；启用共振峰保持后应明显贴近原元音质心。
        let raw_err = (raw_centroid - orig_centroid).abs();
        let kept_err = (kept_centroid - orig_centroid).abs();
        assert!(
            kept_err < raw_err * 0.5,
            "expected formant preservation to cut centroid shift: orig={orig_centroid:.1}Hz raw={raw_centroid:.1}Hz kept={kept_centroid:.1}Hz"
        );
        // 基频仍应成功升高到 ~200 Hz（150 * 2^(5/12) ≈ 200.2 Hz）
        let est_period =
            estimate_period(&kept_out[kept_out.len() / 2..kept_out.len() / 2 + 2048], sr)
                .expect("shifted vowel should remain periodic");
        let est_f0 = sr / est_period;
        assert!(
            (est_f0 - 200.2).abs() < 8.0,
            "expected shifted F0 ~200.2 Hz, got {est_f0:.1} Hz"
        );
    }

    #[test]
    fn formant_factor_shifts_spectral_centroid_monotonically() {
        let sr = 48_000.0;
        let input = synth_vowel(sr, 0.5, 160.0);
        let chunks = input.len().div_ceil(DEFAULT_CHUNK_SAMPLES);
        let voiced = vec![true; chunks];

        let run = |ff: f32| {
            let mut s = PitchShifter::new(
                sr,
                PitchShiftConfig {
                    shift_cents: 200.0,
                    preserve_formants: true,
                    formant_factor: ff,
                    ..PitchShiftConfig::default()
                },
            );
            let (out, _) = s.process(&input, &voiced);
            spectral_centroid_hz(&out, sr)
        };
        let dark = run(0.8);
        let neutral = run(1.0);
        let bright = run(1.25);
        assert!(
            dark < neutral && neutral < bright,
            "expected monotonic formant shift: dark={dark:.1}Hz neutral={neutral:.1}Hz bright={bright:.1}Hz"
        );
    }

    #[test]
    fn formant_preservation_holds_rms_parity_and_works_at_zero_shift() {
        let sr = 48_000.0_f32;
        let n = 48_000usize;
        let input = synth_vowel(sr, 1.0, 220.0);
        let voiced = vec![true; n.div_ceil(DEFAULT_CHUNK_SAMPLES)];
        let slice_rms = |xs: &[f32]| -> f64 {
            let seg = &xs[8_000..40_000];
            let s: f64 = seg.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
            (s / seg.len() as f64).sqrt()
        };
        let orig_rms = slice_rms(&input);
        let orig_centroid = spectral_centroid_hz(&input[8_000..40_000], sr);

        for cents in [500.0_f32, -400.0_f32] {
            let mut shifter = PitchShifter::new(
                sr,
                PitchShiftConfig {
                    shift_cents: cents,
                    preserve_formants: true,
                    formant_factor: 1.0,
                    ..PitchShiftConfig::default()
                },
            );
            let (out, _) = shifter.process(&input, &voiced);
            let diff_db = 20.0 * (slice_rms(&out) / orig_rms.max(1e-12)).log10();
            assert!(
                diff_db.abs() < 0.5,
                "formant preservation at {cents}c drifted loudness by {diff_db:+.2} dB (expected within +/-0.5 dB)"
            );
        }

        // Zero pitch shift with formant_factor != 1.0 must still shift formants.
        let mut f_only = PitchShifter::new(
            sr,
            PitchShiftConfig {
                shift_cents: 0.0,
                preserve_formants: true,
                formant_factor: 1.25,
                ..PitchShiftConfig::default()
            },
        );
        let (out_zero, _) = f_only.process(&input, &voiced);
        let zero_centroid = spectral_centroid_hz(&out_zero[8_000..40_000], sr);
        let zero_diff_db = 20.0 * (slice_rms(&out_zero) / orig_rms.max(1e-12)).log10();
        assert!(
            zero_centroid > orig_centroid * 1.12,
            "0c formant_factor=1.25 was bypassed or too weak: orig={orig_centroid:.1}Hz out={zero_centroid:.1}Hz"
        );
        assert!(
            zero_diff_db.abs() < 0.5,
            "0c formant_factor=1.25 drifted loudness by {zero_diff_db:+.2} dB"
        );
    }
}
