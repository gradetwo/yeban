//! 结构化人性化引擎 v3：分布替换（第一层）+ 自回归记忆（第二层）

use std::f64::consts::TAU;

use yeban_model::music::MICRO_TIMING_MAX_ABS;

/// splitmix64 的黄金常数（与 `yeban-model` / `yeban-theory` 同值）。
pub(crate) const SPLITMIX_GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;

/// splitmix64 的 5 步终结器（与 `yeban-model` 的同名实现逐位一致）。
#[must_use]
pub(crate) fn splitmix64_finalizer(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    x
}

/// 双参 splitmix64 混合：`finalizer(seed + salt·GAMMA + GAMMA)`。
#[must_use]
pub(crate) fn splitmix64_mix(seed: u64, salt: u64) -> u64 {
    splitmix64_finalizer(
        seed.wrapping_add(salt.wrapping_mul(SPLITMIX_GAMMA))
            .wrapping_add(SPLITMIX_GAMMA),
    )
}

/// 按**轨名**派生有效种子：轨内/轨间保持区分，同时跨工程（随机 ULID 不同）可复现。
#[must_use]
pub(crate) fn derive_track_seed(base_seed: u64, track_name: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in track_name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    splitmix64_mix(base_seed, hash)
}

/// 抖动模型（`humanizeClip` 的 `model` 字段；缺省 `Uniform`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HumanizeModel {
    /// 旧均匀抖动（缺省；新字段缺省时走此路）。
    #[default]
    Uniform,
    /// 结构化抖动 v2：高斯 + AR(2) + 阻尼（本模块）。
    Structured,
}

impl HumanizeModel {
    /// 解析 `model` 字段值（小写；未知值返回 `None`，由调用方报
    #[must_use]
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "uniform" => Some(Self::Uniform),
            "structured" => Some(Self::Structured),
            _ => None,
        }
    }
}

/// 自回归系数 α 的缺省值（千分比 800 = α 0.8，偏平滑侧）。
pub const DEFAULT_AR_ALPHA_PERMILLE: u16 = 800;

/// 自回归系数 α 的上界（千分比 950 = α 0.95；再高创新方差过小、
pub const MAX_AR_ALPHA_PERMILLE: u16 = 950;

/// HMM 自留概率 p 的缺省值（千分比 800 = p 0.8，平均每态持续 5 个音）。
pub const DEFAULT_HMM_STAY_PERMILLE: u16 = 800;

/// HMM 自留概率 p 的上界（千分比 990；再高一态可占整段，失去切换意义）。
pub const MAX_HMM_STAY_PERMILLE: u16 = 990;

/// fGn Hurst 指数 H 的缺省值（千分比 810 = H 0.81，DFA α ≈ 0.81）。
pub const DEFAULT_HURST_PERMILLE: u16 = 810;

/// fGn Hurst 指数 H 的下界（千分比 500 = H 0.5，白噪声，无长程相关）。
pub const MIN_HURST_PERMILLE: u16 = 500;

/// fGn Hurst 指数 H 的上界（千分比 950 = H 0.95；再高 Hosking 递推
pub const MAX_HURST_PERMILLE: u16 = 950;

/// fGn 混合权重 w 的缺省值（千分比 500 = w 0.5；fGn 占混合方差的 20%）。
pub const DEFAULT_FGN_WEIGHT_PERMILLE: u16 = 500;

/// fGn 混合权重 w 的上界（千分比 1000 = w 1.0；fGn 与 AR 各占一半方差）。
pub const MAX_FGN_WEIGHT_PERMILLE: u16 = 1000;

/// 第三/四层旋钮（`humanizeClip` 的三个新可选字段；缺省见各常量）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerParams {
    /// HMM 自留概率 p 的千分比（0..=990）。
    pub hmm_stay_permille: u16,
    /// fGn Hurst 指数 H 的千分比（500..=950）。
    pub hurst_permille: u16,
    /// fGn 混合权重 w 的千分比（0..=1000；0 = 关掉第四层）。
    pub fgn_weight_permille: u16,
}

impl Default for LayerParams {
    /// 缺省：自留 800、Hurst 810、fGn 权重 500。
    fn default() -> Self {
        Self {
            hmm_stay_permille: DEFAULT_HMM_STAY_PERMILLE,
            hurst_permille: DEFAULT_HURST_PERMILLE,
            fgn_weight_permille: DEFAULT_FGN_WEIGHT_PERMILLE,
        }
    }
}

impl LayerParams {
    /// 由 `humanizeClip` 的可选字段填缺省（`None` = 各自缺省）。
    #[must_use]
    pub(crate) fn resolve(
        hmm_stay_permille: Option<u16>,
        hurst_permille: Option<u16>,
        fgn_weight_permille: Option<u16>,
    ) -> Self {
        Self {
            hmm_stay_permille: hmm_stay_permille.unwrap_or(DEFAULT_HMM_STAY_PERMILLE),
            hurst_permille: hurst_permille.unwrap_or(DEFAULT_HURST_PERMILLE),
            fgn_weight_permille: fgn_weight_permille.unwrap_or(DEFAULT_FGN_WEIGHT_PERMILLE),
        }
    }
}

/// 隐状态数（precise / slightly-early / slightly-late / free）。
pub const HIDDEN_STATE_COUNT: usize = 4;

/// 隐状态调制的方差因子 `E[scale²] + E[bias²]`（均匀平稳分布下）：
pub const HMM_VARIANCE_FACTOR: f64 = 0.859_375;

/// 结构化路径的参数（解析时缺省已填好，见 [`resolve_structured_params`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StructuredParams {
    /// 时值高斯 σ（tick）。
    pub timing_std_ticks: u64,
    /// 力度高斯 σ。
    pub velocity_std: u64,
    /// 自回归系数 α 的千分比（0..=950）。
    pub ar_alpha_permille: u16,
    /// HMM 自留概率 p 的千分比（0..=990）。
    pub hmm_stay_permille: u16,
    /// fGn Hurst 指数 H 的千分比（500..=950）。
    pub hurst_permille: u16,
    /// fGn 混合权重 w 的千分比（0..=1000；0 = 关掉第四层）。
    pub fgn_weight_permille: u16,
}

impl StructuredParams {
    /// 由 `humanizeClip` 的幅度与可选字段填缺省：
    #[must_use]
    pub(crate) fn resolve(
        time_jitter_ticks: u64,
        velocity_jitter: u8,
        timing_std_ticks: Option<u64>,
        velocity_std: Option<u64>,
        ar_alpha_permille: Option<u16>,
        layers: LayerParams,
    ) -> Self {
        let default_std = |amplitude: u64| -> u64 {
            if amplitude == 0 {
                0
            } else {
                (amplitude / 3).max(1)
            }
        };
        Self {
            timing_std_ticks: timing_std_ticks.unwrap_or_else(|| default_std(time_jitter_ticks)),
            velocity_std: velocity_std.unwrap_or_else(|| default_std(u64::from(velocity_jitter))),
            ar_alpha_permille: ar_alpha_permille.unwrap_or(DEFAULT_AR_ALPHA_PERMILLE),
            hmm_stay_permille: layers.hmm_stay_permille,
            hurst_permille: layers.hurst_permille,
            fgn_weight_permille: layers.fgn_weight_permille,
        }
    }
}

/// splitmix64 驱动的均匀流（Box-Muller 与 AR 的创新源）。
pub(crate) struct SplitMixStream {
    state: u64,
}

impl SplitMixStream {
    /// 以种子开流。
    pub(crate) fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// 下一个 64 位均匀输出。
    pub(crate) fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(SPLITMIX_GAMMA);
        splitmix64_finalizer(self.state)
    }

    /// (0, 1] 上的均匀浮点：`1 − (x >> 11) / 2^53`，永不为 0
    pub(crate) fn next_unit_open(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / 9_007_199_254_740_992.0; // 2^-53
        1.0 - ((self.next_u64() >> 11) as f64 * SCALE)
    }
}

/// Box-Muller：一对独立标准正态抽样（均值 0，标准差 1）。
#[must_use]
pub(crate) fn gaussian_pair(stream: &mut SplitMixStream) -> (f64, f64) {
    let u1 = stream.next_unit_open();
    let u2 = stream.next_unit_open();
    let radius = (-2.0 * libm::log(u1)).sqrt();
    let angle = TAU * u2;
    (radius * libm::cos(angle), radius * libm::sin(angle))
}

/// AR(2) 系数：`φ1 = 3α/2`、`φ2 = −α²/2`（实根形：主根 α、次根 α/2）。
#[must_use]
pub(crate) fn ar_coefficients(alpha_permille: u16) -> (f64, f64) {
    let alpha = f64::from(alpha_permille) / 1000.0;
    (3.0 * alpha / 2.0, -alpha * alpha / 2.0)
}

/// 平稳方差因子 `1 − φ1ρ1 − φ2ρ2`（Yule-Walker：`ρ1 = φ1/(1−φ2)`，
#[must_use]
fn ar_variance_factor(phi1: f64, phi2: f64) -> f64 {
    let rho1 = phi1 / (1.0 - phi2);
    let rho2 = phi1 * rho1 + phi2;
    1.0 - phi1 * rho1 - phi2 * rho2
}

/// 生成 `count` 个平稳标准正态 AR(2) 偏差（均值 0，平稳 σ = 1）。
#[must_use]
pub(crate) fn ar_normals(
    stream: &mut SplitMixStream,
    count: usize,
    alpha_permille: u16,
) -> (Vec<f64>, f64) {
    const BURN_IN: usize = 16;
    let (phi1, phi2) = ar_coefficients(alpha_permille);
    let innovation_std = ar_variance_factor(phi1, phi2).max(0.0).sqrt();
    let mut prev2 = 0.0f64; // d[n−2]
    let mut prev1 = 0.0f64; // d[n−1]
    let mut burn_in_tail = 0.0f64;
    let mut out = Vec::with_capacity(count);
    for step in 0..BURN_IN + count {
        let (z, _) = gaussian_pair(stream);
        let current = phi1 * prev1 + phi2 * prev2 + innovation_std * z;
        prev2 = prev1;
        prev1 = current;
        if step < BURN_IN {
            if step + 1 == BURN_IN {
                burn_in_tail = current;
            }
        } else {
            out.push(current);
        }
    }
    (out, burn_in_tail)
}

/// 隐状态（第三层）：一段演奏里的"手感"模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HiddenState {
    /// 弹得准：偏置 0，尺度 0.5（紧）。
    Precise,
    /// 整体偏早：偏置 −0.5σ，尺度 0.75。
    SlightlyEarly,
    /// 整体偏晚：偏置 +0.5σ，尺度 0.75。
    SlightlyLate,
    /// 放得开：偏置 0，尺度 1.25（宽）。
    Free,
}

impl HiddenState {
    /// 按序号取态（0..=3；均匀抽样用，序号取模）。
    #[must_use]
    fn from_index(index: usize) -> Self {
        match index % HIDDEN_STATE_COUNT {
            0 => Self::Precise,
            1 => Self::SlightlyEarly,
            2 => Self::SlightlyLate,
            _ => Self::Free,
        }
    }

    /// 序号（0..=3；转移时跳过当前态用）。
    #[must_use]
    fn index(self) -> usize {
        match self {
            Self::Precise => 0,
            Self::SlightlyEarly => 1,
            Self::SlightlyLate => 2,
            Self::Free => 3,
        }
    }

    /// 偏置（单位 σ）。
    #[must_use]
    fn bias_sigma(self) -> f64 {
        match self {
            Self::Precise | Self::Free => 0.0,
            Self::SlightlyEarly => -0.5,
            Self::SlightlyLate => 0.5,
        }
    }

    /// 尺度（乘在单位方差序列上）。
    #[must_use]
    fn scale(self) -> f64 {
        match self {
            Self::Precise => 0.5,
            Self::SlightlyEarly | Self::SlightlyLate => 0.75,
            Self::Free => 1.25,
        }
    }
}

/// 生成 `count` 个隐状态（马尔可夫链；初态均匀，转移时以概率 `p`
#[must_use]
pub(crate) fn hmm_states(
    stream: &mut SplitMixStream,
    count: usize,
    stay_permille: u16,
) -> Vec<HiddenState> {
    let stay = f64::from(stay_permille) / 1000.0;
    let mut out = Vec::with_capacity(count);
    if count == 0 {
        return out;
    }
    let mut current = HiddenState::from_index(
        ((stream.next_unit_open() * HIDDEN_STATE_COUNT as f64) as usize)
            .min(HIDDEN_STATE_COUNT - 1),
    );
    for _ in 0..count {
        out.push(current);
        if stream.next_unit_open() >= stay {
            let pick = ((stream.next_unit_open() * 3.0) as usize).min(2);
            let next_index = if pick >= current.index() {
                pick + 1
            } else {
                pick
            };
            current = HiddenState::from_index(next_index);
        }
    }
    out
}

/// 分数高斯噪声自协方差 `γ(k)`（Hurst 指数 H；k ≥ 0；γ(0) = 1）。
/// 生成 `count` 个平稳标准正态分数高斯噪声（Hosking 精确模拟）。
#[must_use]
pub(crate) fn fgn_normals(
    stream: &mut SplitMixStream,
    count: usize,
    hurst_permille: u16,
) -> (Vec<f64>, f64) {
    let total = count + 1;
    let two_h = 2.0 * f64::from(hurst_permille) / 1000.0;
    let mut gamma = Vec::with_capacity(total);
    if total > 0 {
        gamma.push(1.0);
    }
    if total > 1 {
        let mut pow_prev = 0.0f64;
        let mut pow_curr = 1.0f64; // 1^two_h = 1.0
        for k in 1..total {
            let pow_next = libm::pow((k + 1) as f64, two_h);
            gamma.push(0.5 * (pow_next - 2.0 * pow_curr + pow_prev));
            pow_prev = pow_curr;
            pow_curr = pow_next;
        }
    }
    let mut phi = vec![0.0f64; total];
    let mut prev = vec![0.0f64; total];
    let mut values = Vec::with_capacity(total);
    let mut variance = gamma[0]; // v_0 = γ(0) = 1
    for n in 0..total {
        let (z, _) = gaussian_pair(stream);
        if n == 0 {
            values.push(variance.max(0.0).sqrt() * z);
            continue;
        }
        let mut numerator = gamma[n];
        for j in 1..n {
            numerator -= phi[j] * gamma[n - j];
        }
        let phi_nn = if variance > 0.0 {
            numerator / variance
        } else {
            0.0
        };
        prev[1..n].copy_from_slice(&phi[1..n]);
        for j in 1..n {
            phi[j] = prev[j] - phi_nn * prev[n - j];
        }
        phi[n] = phi_nn;
        variance *= 1.0 - phi_nn * phi_nn;
        let mut mean = 0.0;
        for j in 1..=n {
            mean += phi[j] * values[n - j];
        }
        values.push(mean + variance.max(0.0).sqrt() * z);
    }
    let pre = values[0];
    values.remove(0);
    (values, pre)
}

/// 一条通道的结构化偏差（浮点序列，单位 σ）：L2 AR 与 L4 fGn 混合，
#[must_use]
fn structured_floats(
    effective_seed: u64,
    salt_ar: u64,
    salt_fgn: u64,
    salt_hmm: u64,
    count: usize,
    params: &StructuredParams,
    apply_hmm: bool,
) -> (Vec<f64>, f64) {
    let mut ar_stream = SplitMixStream::new(splitmix64_mix(effective_seed, salt_ar));
    let (ar, ar_pre) = ar_normals(&mut ar_stream, count, params.ar_alpha_permille);
    let weight = f64::from(params.fgn_weight_permille) / 1000.0;
    let (mixed, mixed_pre) = if params.fgn_weight_permille == 0 {
        (ar, ar_pre)
    } else {
        let mut fgn_stream = SplitMixStream::new(splitmix64_mix(effective_seed, salt_fgn));
        let (fgn, fgn_pre) = fgn_normals(&mut fgn_stream, count, params.hurst_permille);
        let mix_norm = (1.0 + weight * weight).sqrt();
        let mixed = ar
            .iter()
            .zip(fgn.iter())
            .map(|(a, g)| (a + weight * g) / mix_norm)
            .collect();
        let pre = (ar_pre + weight * fgn_pre) / mix_norm;
        (mixed, pre)
    };
    if !apply_hmm {
        return (mixed, mixed_pre);
    }
    let mut hmm_stream = SplitMixStream::new(splitmix64_mix(effective_seed, salt_hmm));
    let states = hmm_states(&mut hmm_stream, count, params.hmm_stay_permille);
    let norm = (1.0 / HMM_VARIANCE_FACTOR).sqrt();
    let modulated = mixed
        .iter()
        .zip(states.iter())
        .map(|(value, state)| (state.bias_sigma() + state.scale() * value) * norm)
        .collect();
    let first_state = states.first().copied().unwrap_or(HiddenState::Precise);
    let pre = (first_state.bias_sigma() + first_state.scale() * mixed_pre) * norm;
    (modulated, pre)
}

/// 一条通道的生成规约（`structured_channel` 的入参束；参数过多会触发
struct ChannelSpec {
    /// 按轨派生的有效种子。
    effective_seed: u64,
    /// AR 流的盐。
    salt_ar: u64,
    /// fGn 流的盐。
    salt_fgn: u64,
    /// HMM 流的盐（力度不用，预留）。
    salt_hmm: u64,
    /// 音符数。
    count: usize,
    /// 抖动幅度（0 = 不动）。
    amplitude: u64,
    /// 高斯 σ。
    std_dev: u64,
    /// 截断上限（时值 `min(幅度, 240)`，力度 `幅度`）。
    cap: i64,
    /// 是否叠加 HMM 状态调制（只用于时值）。
    apply_hmm: bool,
}

/// 一条通道的结构化偏差：浮点序列 × σ → 取整 → 幅度截断 → 阻尼限摆。
fn structured_channel(spec: ChannelSpec, params: &StructuredParams) -> Vec<i64> {
    if spec.count == 0 || spec.amplitude == 0 {
        return vec![0; spec.count];
    }
    let (floats, pre) = structured_floats(
        spec.effective_seed,
        spec.salt_ar,
        spec.salt_fgn,
        spec.salt_hmm,
        spec.count,
        params,
        spec.apply_hmm,
    );
    let std_dev = spec.std_dev as f64;
    let slew = (spec.cap / 4).max(1);
    let mut prev = ((pre * std_dev).round() as i64).clamp(-spec.cap, spec.cap);
    let mut out = Vec::with_capacity(spec.count);
    for value in floats {
        let raw = ((value * std_dev).round() as i64).clamp(-spec.cap, spec.cap);
        let damped = raw.clamp(prev - slew, prev + slew);
        prev = damped;
        out.push(damped);
    }
    out
}

/// 结构化偏差对：时值偏差（tick）与力度偏差（整数单位）。
#[must_use]
pub(crate) fn structured_deviations(
    effective_seed: u64,
    count: usize,
    time_jitter_ticks: u64,
    velocity_jitter: u8,
    params: &StructuredParams,
) -> StructuredDeviations {
    let timing_cap =
        time_jitter_ticks.min(u64::try_from(MICRO_TIMING_MAX_ABS).unwrap_or(240)) as i64;
    StructuredDeviations {
        timing: structured_channel(
            ChannelSpec {
                effective_seed,
                salt_ar: 0,
                salt_fgn: 2,
                salt_hmm: 4,
                count,
                amplitude: time_jitter_ticks,
                std_dev: params.timing_std_ticks,
                cap: timing_cap,
                apply_hmm: true,
            },
            params,
        ),
        velocity: structured_channel(
            ChannelSpec {
                effective_seed,
                salt_ar: 1,
                salt_fgn: 3,
                salt_hmm: 5,
                count,
                amplitude: u64::from(velocity_jitter),
                std_dev: params.velocity_std,
                cap: i64::from(velocity_jitter),
                apply_hmm: false,
            },
            params,
        ),
    }
}

/// 结构化偏差对（时值 tick + 力度单位）。
pub struct StructuredDeviations {
    /// 每音时值偏差（tick；与 tick 排序后的音符一一对应）。
    pub timing: Vec<i64>,
    /// 每音力度偏差（与 tick 排序后的音符一一对应）。
    pub velocity: Vec<i64>,
}

/// 列出所有可用的内置律动模板 ID（来自 `yeban-theory` Groove Pool）。
#[must_use]
pub fn available_groove_ids() -> Vec<&'static str> {
    yeban_theory::BUILTIN_GROOVES.iter().map(|g| g.id).collect()
}

/// 按名称把内置律动模板（如 `"mpc_58"`、`"ukg_2step"`、`"dilla_drunk"`）零分配就地应用到音符列表。
pub fn apply_named_groove(
    notes: &mut [(u64, u8, u64)],
    groove_id: &str,
    step_ticks: u64,
    amount: f32,
) -> Result<&'static str, String> {
    let Some(tpl) = yeban_theory::groove_template(groove_id) else {
        return Err(format!("unknown groove template `{groove_id}`"));
    };
    tpl.apply_to_notes_in_place(notes, step_ticks, amount);
    Ok(tpl.name_zh)
}

#[cfg(test)]
mod groove_pool_mcp_tests {
    use super::*;

    #[test]
    fn apply_named_groove_modifies_offbeat_in_place_and_rejects_unknown() {
        assert!(available_groove_ids().contains(&"ukg_2step"));
        let mut notes = vec![(0, 100, 240), (240, 100, 240)];
        let name = apply_named_groove(&mut notes, "mpc_58", 240, 1.0).expect("valid groove");
        assert!(!name.is_empty());
        assert_eq!(notes[0].0, 0);
        assert!(notes[1].0 > 240, "odd 16th step should swing late");
        assert!(apply_named_groove(&mut notes, "nonexistent", 240, 1.0).is_err());
    }
}
