//! 周期重采样移调器：逐样本类 PSOLA 修音（P1-1，vocaledit Phase 2 第一项）。
//!
//! 本模块实现 Phase 2 渲染链的 DSP 移调腿（跟进清单 P1-1、开发计划 §5）：
//!
//! * **逐样本周期重采样**：输出指针每采样前进 `ratio` 个输入采样；当输入
//!   指针越过一个整周期边界时，插入（重复）或删除（跳过）一个整周期，
//!   使输出时长与输入逐位相同、音高按 `ratio` 移动。跳变量恒为一个整
//!   周期，故跳变前后相位推进不变（输出仍是同频率的周期信号）。
//! * **约 5 采样前视**：周期边界的重复跳变不在越过瞬间执行，而是经
//!   [`PitchShiftConfig::lookahead_samples`] 个输出采样确认后再执行；
//!   删除跳变在边界处立即执行（删的是已判定无用的材料，延迟只会多发
//!   已判死刑的采样）。
//! * **无硬复位**：读指针 [`PitchShifter::in_pos`] 是跨 `process` 调用、
//!   跨浊音／清音边界连续的状态，永不 snap 回写指针。清音段内读指针
//!   以 1.0 推进（地址连续），浊音段恢复时从当前地址续读。
//! * **snap 与检测器 valid 是独立开关**：
//!   [`PitchShiftConfig::snap_to_semitone`] 把移调量吸附到最近半音；
//!   检测器 valid 以每 chunk 的 `voiced` 标志传入，决定该 chunk 走
//!   移调还是直通。两者互不干涉。
//! * **收据**：每次 [`PitchShifter::process`] 返回
//!   [`PitchShiftReceipt`]，每 chunk 标记路由、施加的音分、浊音标志、
//!   所用周期、插／删周期数与过渡淡入淡出。
//!
//! # 离线限定
//!
//! 本模块只用于离线渲染，绝不进入实时回调（与 `vocal_timemap` 同款
//! 离线限定）：`process` 分配输出与收据；周期估计按 chunk 做自相关，
//! 不是逐采样定长预算。
//!
//! # 命名（ADR-0067 §1 教训）
//!
//! 移调量以**音分**（`shift_cents`）为唯一输入口径，内部比率
//! `ratio = 2^(cents/1200)` 由 [`pitch_ratio_from_cents`] 换算；
//! 共振峰保持只用 factor 语义（[`PitchShiftConfig::formant_factor`]），
//! 且本模块不做共振峰修正——只接受 `1.0`，其余值在构造时拒绝。
//! `formant_base` 式调用永不恢复。
//!
//! # Clean-room
//!
//! 本模块只按跟进清单 P1-1 的算法描述重写（逐样本周期重采样、5 采样
//! 前视、无硬复位、snap／valid 开关、收据），未打开、未对照、未粘贴
//! 任何 OpenTune 代码。OpenTune 本体 AGPL-3.0，禁入 MIT 仓库。
//!
//! # 周期估计
//!
//! 每 chunk 用归一化自相关估计周期（F0 范围 50–1000 Hz，与
//! `vocal_refine` 同口径），峰值取抛物线插值亚采样精度。已有上一周期
//! 时先在 −25%/+33% 窄窗内跟踪，跟踪失败再全窗重搜。估计值只在与当前网格
//! 周期相对偏差超过 [`PitchShiftConfig::reanchor_relative_change`]
//! 时才重锚网格（累计偏差口径，非单 chunk 增量），避免抖动。
//!
//! # 局限
//!
//! * 周期估计假设 chunk 内近似稳态周期信号；滑音／颤音每 chunk 重锚，
//!   平均音高仍对，但瞬时相位有约一个周期的量化。
//! * 浊音／清音边界用 [`PitchShiftConfig::transition_fade_s`] 线性
//!   淡入淡出衔接（默认 5 ms）； abrupt 起音＋无淡入淡出时，边界处
//!   仍可能出现约一个周期的相位台阶（见测试
//!   `boundary_no_click_gradual_without_fade` 的对照说明）。
//! * 共振峰不修正（factor 恒 1.0）：大移调量下音色会随音高漂移，
//!   与 P0-1 路由的 ≥75 音分走神经腿的设定一致（大偏差不走本腿）。
//!
//! # 漂移携带（drift carry）
//!
//! 切块渲染时，每 chunk 用新实例会丢失读指针漂移：整行实例带着漂移
//! （读指针减已处理输出采样数，界约为一个周期）进浊音恢复，新实例
//! 从零起步，两路输出差一个恒定时移（见 `vocal_chunk` 的等价性实测，
//! 根因见 `~/workspace/vocaledit-phase2/REPORT-p1-2.md` §9 与
//! `REPORT-adjudication.md` §1.3(a)）。
//! [`DriftState`] 是 `process` 结束时影响后续输出的全部可恢复状态；
//! 上一 chunk 结束时 [`PitchShifter::drift_state`] 捕获它，下一 chunk
//! 的新实例在渲染前 [`PitchShifter::restore_drift`] 装入它，滞后归零，
//! 切块输出与整行输出逐位相同。
//!
//! **读指针按绝对坐标存**：[`PitchShifter::in_pos`] 与周期网格
//! （`period_start`／`next_boundary`）一律是相对整行输入起点的绝对
//! 坐标（`input_origin` 是本实例输入在整行中的起点，`process` 只在
//! 索引 slice 时减它）。这样两路实例做的 f64 运算逐位相同——
//! 相对坐标会在不同量级累加 `ratio`，插值权重末位不同，输出差 1 个
//! f32 ulp（实测最大 5.96e-08，与 P1-2 记的 lead-in／硬切浮点舍入
//! 同量级）。恢复时读指针按 `output_pos` 与新渲染起点的差回退：
//! lead-in 段是纯静音直通，读指针在段内按 1.0 推进，回退精确；
//! 因此同一快照对硬切（起点＝切点）与 lead-in 交叠（起点＝切点减
//! lead_in）都正确。
//!
//! 计数收据（累计插入／删除周期数）是纯诊断计数，不影响音频，不携带：
//! 每 chunk 实例的收据计数从 0 起，与现行 fresh-instance 语义一致。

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
/// `cents > 0` 表示升高（比率大于 1）。
pub fn pitch_ratio_from_cents(cents: f32) -> f64 {
    pow(2.0, f64::from(cents) / 1200.0)
}

/// 移调器配置：全部阈值与开关均可配置，默认值钉死（见各字段）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PitchShiftConfig {
    /// 移调量（音分）。正值升高，负值降低。默认 `0.0`。
    pub shift_cents: f32,
    /// snap 模式：为真时移调量吸附到最近的半音（100 音分整数倍）。
    /// 默认 `false`。
    pub snap_to_semitone: bool,
    /// 共振峰保持因子。**只接受 `1.0`（不做共振峰修正）**，
    /// 其余值在构造时拒绝。默认 `1.0`。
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
    /// 默认 `0.005`。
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
    ///
    /// # Panics
    ///
    /// `|shift_cents| > 1200`、`formant_factor != 1.0`、`lookahead_samples
    /// > 64`、`chunk_samples == 0`、`estimation_window_samples < 512`、
    /// `min_autocorr_peak` 不在 `(0, 1)` 内、`reanchor_relative_change`
    /// 不在 `(0, 0.5]` 内、`transition_fade_s < 0` 时 panic。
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
    /// |偏差| ≥ 路由阈值）。移调器自身永不产生本路由，只由
    /// `HybridPitchRouter` 标记（该模块仅测试编译，见 T-FIX-258）。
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
    /// `|cents_applied|`；P0-1 路由层覆写为块内有声帧实测的最大
    /// |偏差|（路由决策的依据，见
    /// `chunk_needs_vocoder`；该模块仅测试编译，见 T-FIX-258）。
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
/// 后续输出的全部可恢复状态（见模块文档「漂移携带」）。全部位置量
/// 都是输入绝对坐标（相对整行输入起点），与
/// [`PitchShifter::restore_drift`] 的 `input_start` 配合换算。
///
/// 快照不含累计插入／删除周期数：那是纯诊断计数，不影响音频；
/// 每 chunk 实例的收据计数从 0 起。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriftState {
    /// 读指针（输入绝对坐标）：整行实例在捕获时刻的读指针位置。
    pub read_pos: f64,
    /// 捕获时刻的输出位置（输入绝对坐标）：`input_origin + 已处理输出采样数`。
    /// 恢复时读指针按它与新渲染起点的差回退（见 [`PitchShifter::restore_drift`]）。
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
/// （采样数，钳制到 `[-1, 1]`）。
fn parabolic_peak(y0: f32, y1: f32, y2: f32) -> f32 {
    let denom = y0 - 2.0 * y1 + y2;
    if denom.abs() <= f32::EPSILON {
        return 0.0;
    }
    (0.5 * (y0 - y2) / denom).clamp(-1.0, 1.0)
}

/// 在已算好的自相关值上选周期：`values[i]` 对应滞后 `min_lag + i`。
/// 取全局最大值；若其 90% 以上另有更小滞后的局部峰，取最小的那个
/// （避免取到周期的整数倍，即倍频程错误）；抛物线插值给亚采样精度。
/// 峰值低于 `min_peak` 时返回 `None`。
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
/// 窗短于 [`MIN_ESTIMATION_WINDOW_SAMPLES`]、能量为零、或峰值低于
/// `min_peak` 时失败。
/// `prev` 给出上一周期时，先在 `±20%` 窄窗内跟踪，跟踪失败再全窗重搜。
/// 本函数是公开的测量辅助（供测试与后续 P0-1 路由复用），不是生产
/// F0 检测器；生产测量用 FCPE（见跟进清单 §3）。
pub fn estimate_period(samples: &[f32], sample_rate: f32) -> Option<f32> {
    estimate_period_tracked(samples, sample_rate, DEFAULT_MIN_AUTOCORR_PEAK, None)
}

/// 基于 `realfft`（纯 `f64` 确定性实数 FFT）批量计算 `lo..=hi` 滞后的归一化自相关。
///
/// 依据 Wiener-Khinchin 定理：零填充至 `fft_len >= 2 * n` 后，
/// `IRFFT(|RFFT(x)|²)[lag] / fft_len == Σ x[i]·x[i+lag]`，与 [`autocorr_at`]
/// 在 `f64` 下误差 < `1e-13`（转 `f32` 基本逐位一致），复杂度从 `O(N × Lags)` 降至 `O(N log N)`。
fn autocorr_range_fft(samples: &[f32], energy: f32, lo: usize, hi: usize) -> Vec<f32> {
    use realfft::RealFftPlanner;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    type CachedFft = (
        Arc<dyn realfft::RealToComplex<f64>>,
        Arc<dyn realfft::ComplexToReal<f64>>,
    );

    thread_local! {
        static PLANS: RefCell<BTreeMap<usize, CachedFft>> = const { RefCell::new(BTreeMap::new()) };
    }

    let n = samples.len();
    let fft_len = (n.saturating_mul(2)).next_power_of_two().max(64);
    let (r2c, c2r) = PLANS.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(pair) = map.get(&fft_len) {
            return (Arc::clone(&pair.0), Arc::clone(&pair.1));
        }
        let mut planner = RealFftPlanner::<f64>::new();
        let fwd = planner.plan_fft_forward(fft_len);
        let inv = planner.plan_fft_inverse(fft_len);
        map.insert(fft_len, (Arc::clone(&fwd), Arc::clone(&inv)));
        (fwd, inv)
    });

    let mut time = vec![0.0_f64; fft_len];
    for (dst, &src) in time.iter_mut().zip(samples.iter()) {
        *dst = f64::from(src);
    }
    let mut freq = r2c.make_output_vec();
    r2c.process(&mut time, &mut freq)
        .expect("realfft forward length matches plan");
    for bin in &mut freq {
        bin.re = bin.norm_sqr();
        bin.im = 0.0;
    }
    c2r.process(&mut freq, &mut time)
        .expect("realfft inverse length matches plan");
    let inv_scale = 1.0 / (fft_len as f64 * f64::from(energy));
    (lo..=hi)
        .map(|lag| (time[lag] * inv_scale) as f32)
        .collect()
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
    if let Some(p) = prev {
        let lo = ((p * 0.75).round() as usize).max(min_lag);
        let hi = ((p * 1.33).round() as usize).min(max_lag);
        if hi > lo {
            let values: Vec<f32> = if hi - lo <= 64 {
                (lo..=hi)
                    .map(|lag| autocorr_at(samples, energy, lag))
                    .collect()
            } else {
                autocorr_range_fft(samples, energy, lo, hi)
            };
            if let Some(period) = pick_period(&values, lo, min_peak) {
                return Some(period);
            }
        }
    }
    let values = if max_lag - min_lag <= 64 {
        (min_lag..=max_lag)
            .map(|lag| autocorr_at(samples, energy, lag))
            .collect()
    } else {
        autocorr_range_fft(samples, energy, min_lag, max_lag)
    };
    pick_period(&values, min_lag, min_peak)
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
///
/// 状态（读指针、周期网格、误差扩散进位、待执行的重复跳变、上一
/// chunk 的浊音模式）跨 `process` 调用保持，流式处理时不要在中途
/// 另建实例；重头开始用 [`PitchShifter::reset`]。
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
    /// [`PitchShifter::restore_drift`] 按新 chunk 的渲染起点设置。
    /// 读指针与周期网格一律存绝对坐标，`process` 只在索引 slice 时减它。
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
    /// 以来已处理（输出）的采样总数；供 [`PitchShifter::drift_state`]
    /// 算漂移（`in_pos - processed`）。只记数，不分配。
    processed: usize,
}

impl PitchShifter {
    /// 构造移调器。`sample_rate` 须 ≥ [`crate::MIN_SAMPLE_RATE`]。
    ///
    /// # Panics
    ///
    /// 配置不合法（见 [`PitchShiftConfig::validate`]）或采样率低于
    /// 下限时 panic。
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
    /// 周期网格、误差扩散进位、淡入淡出）不动。P0-1 路由用它在
    /// [`PitchShifter::process_with_shift_schedule`] 里按 chunk 换量；
    /// 比率变化立即作用于逐采样推进，周期发射计划在下一个周期边界
    /// 处按新比率重算（本周期内沿用旧计划，`carry` 吸收分数误差）。
    /// 移调量只改音高、不改时长：读指针连续，chunk 边界处只有速率
    /// 变化、没有位置跳变。
    ///
    /// # Panics
    ///
    /// `|cents| > 1200` 时 panic（与 [`PitchShiftConfig::validate`]
    /// 同口径）。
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
    /// 配置与采样率不变。
    /// 重置全部流式状态（读指针、周期网格、进位、淡入淡出），
    /// 配置与采样率不变。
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
    ///
    /// 调用方须保证本实例自构造（或上次
    /// [`PitchShifter::restore_drift`]）以来只处理过同一段连续输入
    /// （分块渲染里每实例恰调一次 `process`，天然满足）。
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
    /// 装入本实例，使本实例从 `input_start`（本实例将要处理的输入在
    /// 整行中的绝对起点）起的行为，与整行实例在同一位置的行为逐位相同。
    ///
    /// 读指针按 `state.output_pos` 与 `input_start` 的差回退：硬切时
    /// 两者相等，读指针原样装入；lead-in 交叠时 `input_start` 在
    /// `output_pos` 之前，回退量恰是 lead_in 段长——该段是纯静音直通，
    /// 读指针按 1.0 推进，回退精确。网格坐标是绝对的，不动。
    /// `input_start` 不得大于 `state.output_pos`（不能向未来恢复）。
    ///
    /// 须在 fresh 实例（或 [`PitchShifter::reset`] 之后）的第一次
    /// `process` 调用前调用；已处理过输入后调用时 panic。恢复后累计
    /// 插入／删除计数从 0 起（见 [`DriftState`]）。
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
    ///
    /// * `input`：输入采样（`f32`，单声道）。
    /// * `voiced`：每 chunk 的检测器 valid 标志（浊音为真）；长度
    ///   应为 `ceil(input.len() / chunk_samples)`，不足按清音计，
    ///   多余忽略。
    ///
    /// 返回 `(输出采样, 收据)`。输出长度恒等于输入长度（时长逐位
    /// 不变）；移调量为 0 时输出与输入逐位相同（快速路径）。
    /// 本函数只用于离线渲染（见模块文档）。
    pub fn process(&mut self, input: &[f32], voiced: &[bool]) -> (Vec<f32>, PitchShiftReceipt) {
        self.process_inner(input, voiced, None)
    }

    /// 按 chunk 移调表移调一整段单声道音频（P0-1 路由用）。
    ///
    /// 与 [`PitchShifter::process`] 相同，但每个 chunk 的移调量取自
    /// `shift_cents_per_chunk[c]`（不足按 `0.0` 计，多余忽略），
    /// 调用期间用 [`PitchShifter::set_shift_cents`] 在 chunk 边界处换量；
    /// 返回前恢复调用前的移调量配置。全部 chunk 移调量均为 0 时走
    /// 与 `process` 相同的快速路径（输出与输入逐位相同）。
    /// 本函数只用于离线渲染（见模块文档）。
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
            // 读指针是绝对坐标，估计窗按相对坐标索引当前 slice。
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
    /// 越过尾端时保持最后一个采样）。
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
    /// 时按计划重复或跳过一个整周期。重复跳变经前视确认后执行。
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
    /// 进位），小数部分累计进 `carry`，长期平均恰为 `ratio`。
    fn plan_next_period(&mut self) {
        let target = self.ratio + self.carry;
        let planned = target.floor().max(0.0) as u32;
        self.carry = target - f64::from(planned);
        self.emissions_planned = planned;
    }

    /// 网格前进一个周期：计划下一周期；计划为 0 的周期立即跳过
    /// （删除），直至下一周期计划 ≥ 1。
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
    /// 网格起点即当前读指针（边界与当前相位对齐）；计划为 0 的首个
    /// 周期立即跳过。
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
