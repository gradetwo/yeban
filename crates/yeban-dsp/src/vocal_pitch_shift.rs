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
    /// 共振峰保持因子。**只接受 `1.0`（不做共振峰修正）**，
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
            self.formant_factor == 1.0,
            "formant correction is not implemented: formant_factor must be 1.0, got {}",
            self.formant_factor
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
        (output, receipt)
    }

    /// 在当前读指针处读一个采样（线性插值；整数位置精确返回原值；
    fn read_at(input: &[f32], pos: f64) -> f32 {
        if input.is_empty() {
            return 0.0;
        }
        if pos <= 0.0 {
            return input[0];
        }
        let i = pos.floor() as usize;
        if i >= input.len() - 1 {
            return input[input.len() - 1];
        }
        let t = (pos - i as f64) as f32;
        if t <= 0.0 {
            return input[i];
        }
        input[i] * (1.0 - t) + input[i + 1] * t
    }

    /// 按当前模式产生一个移调采样：读指针前进 `ratio`，越过周期边界
    fn shifted_sample(&mut self, input: &[f32]) -> f32 {
        if self.period.is_none() {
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
        let out = Self::read_at(input, self.in_pos - self.input_origin as f64);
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

    /// 执行一个已确认的重复跳变：读指针后退一个整周期（重读该周期）。
    fn execute_repeat(&mut self) {
        if let Some(p) = self.period {
            self.in_pos -= f64::from(p);
            self.inserted_total += 1;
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

    /// 跳过一个整周期（删除）：读指针前进一个周期，网格同步前进。
    fn skip_one_period(&mut self) {
        let Some(p) = self.period else {
            return;
        };
        let period = f64::from(p);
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
