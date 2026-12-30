//! 通道条：把既有器件串成一条固定顺序的**逐样本**链。[ARCH-RT-001] [ARCH-DET-001] [ARCH-DSP-001]

use crate::compressor::{Compressor, CompressorParams};
use crate::filter::LadderFilter;
use crate::math::{clamp_or, db_to_gain, finite_or_zero, sanitise_sample_rate};
use crate::meter::{dbfs, sanitize_sample};
use crate::shaping::{Biquad, EqParams, ShapingEq};
use crate::smoothing::ParamSmoother;

/// 增益级（输入 / 输出）的**下界**（dB）。`-60 dB` ≈ 增益 `0.001`。
pub const MIN_GAIN_DB: f32 = -60.0;

/// 增益级（输入 / 输出）的**上界**（dB）。`+24 dB` ≈ 增益 `15.849`。
pub const MAX_GAIN_DB: f32 = 36.0;

/// 低通截止频率的下界（Hz）。
pub const MIN_CUTOFF_HZ: f32 = 20.0;

/// 低通截止频率的上界（Hz）。这个值在 44.1 kHz 下仍低于 Nyquist，
pub const MAX_CUTOFF_HZ: f32 = 20_000.0;

/// 内部 EQ 分块的帧数。
pub const EQ_CHUNK_FRAMES: usize = 64;

/// mono-maker 转折频率的上界（Hz）。
pub const MAX_MONO_BELOW_HZ: f32 = 1000.0;

/// mono-maker 的旁通阈值（Hz）：`mono_below_hz <= 0` 时整级不执行。
pub const MONO_BELOW_BYPASS_HZ: f32 = 0.0;

/// 低通滤波级的参数（支持 24 dB/oct Ladder 与 12 dB/oct 二阶 Butterworth）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterParams {
    /// 截止频率（Hz），钳到 `[`[`MIN_CUTOFF_HZ`]`, `[`MAX_CUTOFF_HZ`]`]`。
    pub cutoff_hz: f32,
    /// 谐振量（`0..=1` 的旋钮值；24 dB/oct Ladder 模式生效）。
    pub resonance: f32,
    /// 驱动量（`0..=1` 的旋钮值；24 dB/oct Ladder 模式生效）。
    pub drive: f32,
    /// 滚降斜率（dB/oct）：`12.0` = 二阶 Butterworth，`24.0` = 四阶 Ladder（缺省 `24.0`）。
    pub slope_db_oct: f32,
}

impl FilterParams {
    /// 二阶 Butterworth 斜率（12 dB/oct）。
    pub const SLOPE_12: f32 = 12.0;
    /// 四阶 Ladder 斜率（24 dB/oct，缺省）。
    pub const SLOPE_24: f32 = 24.0;

    /// 默认参数：截止 `20 kHz`（链上最透明的一侧）、无谐振、无驱动、24 dB/oct。
    pub const DEFAULT: Self = Self {
        cutoff_hz: MAX_CUTOFF_HZ,
        resonance: 0.0,
        drive: 0.0,
        slope_db_oct: Self::SLOPE_24,
    };

    /// 是否使用 12 dB/oct 二阶 Butterworth 低通。
    #[must_use]
    pub fn is_12db(self) -> bool {
        self.slope_db_oct <= 18.0
    }

    /// 返回把每个字段钳到合法域后的副本。**全定义**：任何输入（含 `NaN`/`∞`）都有返回值。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let slope_db_oct = if !self.slope_db_oct.is_finite() || self.slope_db_oct > 18.0 {
            Self::SLOPE_24
        } else {
            Self::SLOPE_12
        };
        Self {
            cutoff_hz: clamp_or(self.cutoff_hz, MIN_CUTOFF_HZ, MAX_CUTOFF_HZ, MAX_CUTOFF_HZ),
            resonance: clamp_or(self.resonance, 0.0, 1.0, 0.0),
            drive: clamp_or(self.drive, 0.0, 1.0, 0.0),
            slope_db_oct,
        }
    }
}

impl Default for FilterParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 低切（高通）参数。`#341`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HpfParams {
    /// 转折频率（Hz）。滤波时钳到 `20..=1000`；`<= 0` 表示旁通。
    pub freq_hz: f32,
}

impl HpfParams {
    /// 低于等于此频率视为旁通。`0 Hz` 是"关"的哨兵值（与 mono-maker 的
    pub const BYPASS_HZ: f32 = 0.0;
    /// 滤波频率下界（Hz）。高于 0 但低于此值的频率钳到此处。
    pub const MIN_HZ: f32 = 20.0;
    /// 频率上界（Hz）。
    pub const MAX_HZ: f32 = 1000.0;
    /// 固定 Q（Butterworth，`1/√2`）。
    pub const Q: f32 = core::f32::consts::FRAC_1_SQRT_2;
    /// 默认：旁通。
    pub const DEFAULT: Self = Self {
        freq_hz: Self::BYPASS_HZ,
    };

    /// 钳到合法域；`<= 0` 与非有限值归到**旁通**（最不改变信号的一侧）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            freq_hz: if !self.freq_hz.is_finite() || self.freq_hz <= Self::BYPASS_HZ {
                Self::BYPASS_HZ
            } else {
                self.freq_hz.clamp(Self::MIN_HZ, Self::MAX_HZ)
            },
        }
    }

    /// 是否旁通。
    #[must_use]
    pub fn is_bypassed(self) -> bool {
        self.freq_hz <= Self::BYPASS_HZ
    }
}

impl Default for HpfParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 动态 EQ 参数。`#342`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynEqParams {
    /// 被处理频带的中心频率（Hz）。钳到 `80..=12000`。
    pub freq_hz: f32,
    /// 触发阈值（dBFS，带通电平）。钳到 `-60..=0`。
    pub threshold_db: f32,
    /// 最大衰减量（dB，正数）。钳到 `0..=18`；`0` = 旁通。
    pub max_cut_db: f32,
    /// ⭐ 带通/峰值的 Q（`#346`，本仓新增）。钳到 `0.3..=8.0`。
    pub q: f32,
    /// ⭐ 压缩比（`#346`）。钳到 `1.0..=20.0`；`1.0` = 不压（等价旁通）。
    pub ratio: f32,
    /// 向上动态提升模式（`false` = 传统超阈衰减，`true` = 超阈向上动态提升）。
    pub upward: bool,
    /// REQ-06: 动态 EQ 起音时间（ms，0.5..=200，默认 8.0）。
    pub attack_ms: f32,
    /// REQ-06: 动态 EQ 释音时间（ms，5.0..=2000，默认 160.0）。
    pub release_ms: f32,
}

impl DynEqParams {
    /// 中心频率下界（Hz）。
    pub const MIN_FREQ: f32 = 80.0;
    /// 中心频率上界（Hz）。
    pub const MAX_FREQ: f32 = 12000.0;
    /// Q 的缺省值（与 EQ 中频段的默认带宽同量级）。
    pub const Q: f32 = 0.9;
    /// Q 的合法域（下界 ⇒ 约两个八度；上界 ⇒ 约 1/6 八度，够"扫点"）。
    pub const MIN_Q: f32 = 0.3;
    /// Q 的合法域上界。
    pub const MAX_Q: f32 = 8.0;
    /// 压缩比的缺省值。
    pub const RATIO: f32 = 4.0;
    /// 压缩比的合法域（`1.0` = 不压）。
    pub const MIN_RATIO: f32 = 1.0;
    /// 压缩比的合法域上界。
    pub const MAX_RATIO: f32 = 20.0;
    /// 起振时间常数（秒）。`8 ms` 跟得上音符包络，慢到不会在单个周期上抽气。
    pub const ATTACK_S: f32 = 0.008;
    /// 释放时间常数（秒）。`160 ms` 让句子之间能回位。
    pub const RELEASE_S: f32 = 0.160;
    /// 衰减量上界（dB）。
    pub const MAX_CUT_DB: f32 = 18.0;
    /// 阈值下界（dBFS）。
    pub const MIN_THRESHOLD_DB: f32 = -60.0;
    /// 阈值上界（dBFS）。
    pub const MAX_THRESHOLD_DB: f32 = 0.0;
    /// 默认：**旁通**（`max_cut_db = 0`），因此未配置的通道条与接线前逐位相同。
    pub const DEFAULT: Self = Self {
        freq_hz: 300.0,
        threshold_db: -24.0,
        max_cut_db: 0.0,
        q: Self::Q,
        ratio: Self::RATIO,
        upward: false,
        attack_ms: Self::ATTACK_S * 1000.0,
        release_ms: Self::RELEASE_S * 1000.0,
    };

    /// 钳到合法域；非有限值归到**旁通**。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            freq_hz: clamp_or(self.freq_hz, Self::MIN_FREQ, Self::MAX_FREQ, 300.0),
            threshold_db: clamp_or(
                self.threshold_db,
                Self::MIN_THRESHOLD_DB,
                Self::MAX_THRESHOLD_DB,
                -24.0,
            ),
            max_cut_db: clamp_or(self.max_cut_db, 0.0, Self::MAX_CUT_DB, 0.0),
            q: clamp_or(self.q, Self::MIN_Q, Self::MAX_Q, Self::Q),
            ratio: clamp_or(self.ratio, Self::MIN_RATIO, Self::MAX_RATIO, Self::RATIO),
            upward: self.upward,
            attack_ms: clamp_or(self.attack_ms, 0.5, 200.0, Self::ATTACK_S * 1000.0),
            release_ms: clamp_or(self.release_ms, 5.0, 2000.0, Self::RELEASE_S * 1000.0),
        }
    }

    /// 是否旁通。
    #[must_use]
    pub fn is_bypassed(self) -> bool {
        self.max_cut_db <= 0.0
    }
}

impl Default for DynEqParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 通道条的全部参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelStripParams {
    /// 输入增益（trim，dB）。链上**第一级**。钳到 `[`[`MIN_GAIN_DB`]`, `[`MAX_GAIN_DB`]`]`。
    pub input_gain_db: f32,
    /// 低切级参数（`#341`）。链上**第二级**，在 EQ 之前。
    pub hpf: HpfParams,
    /// 是否执行 EQ 级（见模块注释 §4 的旁通语义）。
    pub eq_enabled: bool,
    /// EQ 参数，直接交给 [`ShapingEq::process`]。
    pub eq: EqParams,
    /// 是否执行滤波级。
    pub filter_enabled: bool,
    /// 低通参数。
    pub filter: FilterParams,
    /// 是否执行动态级。
    pub compressor_enabled: bool,
    /// 压缩器参数，**复用** [`CompressorParams`]（本模块不定义第二份）。
    pub compressor: CompressorParams,
    /// 动态 EQ 参数（`#342`）。链上**第四级**，在 EQ 之后、低通之前。
    pub dyn_eq: DynEqParams,
    /// 立体声宽度（M/S 缩放，`#343`）。`1.0` = 原样，`0.0` = 单声道，`2.0` = 加倍。
    pub width: f32,
    /// 分频立体声宽度转折频率（Hz，0..=2000；`0` = 全频段 M/S 宽度，>0 时仅高于该频率的 side 应用 `width` 缩放）。
    pub width_crossover_hz: f32,
    /// 分频点以下 side 的衰减量（0..=1，默认 0；1 = 低频 side 完全静音实现 bass-mono，高频仍按 `width` 展宽）。
    pub width_bass_mono: f32,
    /// 分频立体声宽度低通斜率（dB/oct，12 或 24；默认 12 = 单级二阶 Butterworth；24 = 两级级联，REQ-13）。
    pub width_slope: f32,
    /// M/S 侧频增益（dB，全频段 side 线性缩放；`0` = 旁通，±18 dB 钳制）。
    pub ms_side_gain_db: f32,
    /// ⭐ **M/S 中频增益**（`#346`，本仓新增）：只加在 **mid** 上的一个峰值均衡（dB）。
    pub ms_mid_gain_db: f32,
    /// M/S 中频峰值的中心频率（Hz）。钳到 `100..=12000`。
    pub ms_mid_freq_hz: f32,
    /// **mono-maker**（`#344`）：把这个频率以下的 side 分量整段丢掉的转折频率（Hz）。
    pub mono_below_hz: f32,
    /// 输出增益（通道条末级，非界面推子；界面无读数，仅自动化/MCP 可写，dB）。
    pub output_gain_db: f32,
    /// 通道条输出硬上限（dBFS，-24..=0，默认 0）：在 output_gain_db/平衡/极性之后按 ±ceiling 限幅。
    pub ceiling_db: f32,
    /// 立体声平衡（-1..=1，缺省 0 = 居中；正数衰减左声道，负数衰减右声道，线性定律）。
    pub balance: f32,
    /// 交换左右声道（0/1，缺省 0）。
    pub swap_lr: bool,
    /// 左声道极性反转（0/1，缺省 0）。
    pub invert_left: bool,
    /// 右声道极性反转（0/1，缺省 0）。
    pub invert_right: bool,
}

impl ChannelStripParams {
    /// M/S 中频的下界（Hz）：低于此值等于"只在低频中央加厚"，那是 `eq.low_*` 的活。
    pub const MS_MID_MIN_HZ: f32 = 100.0;
    /// M/S 中频的上界（Hz）。
    pub const MS_MID_MAX_HZ: f32 = 12000.0;
    /// M/S 中频的固定 Q（与 `eq.mid_q` 的缺省同量级：一个八度左右）。
    pub const MS_MID_Q: f32 = 0.9;

    /// 默认参数：输入 / 输出增益 `0 dB`（数学恒等），三级**全部启用**，
    pub const DEFAULT: Self = Self {
        input_gain_db: 0.0,
        hpf: HpfParams::DEFAULT,
        eq_enabled: true,
        eq: EqParams {
            low_gain: 0.0,
            low_freq: 200.0,
            mid_gain: 0.0,
            mid_freq: 1000.0,
            mid_q: 0.9,
            mid2_gain: 0.0,
            mid2_freq: 3000.0,
            mid2_q: 0.9,
            mid3_gain: 0.0,
            mid3_freq: 500.0,
            mid3_q: 1.2,
            mid4_gain: 0.0,
            mid4_freq: 5000.0,
            mid4_q: 1.2,
            high_gain: 0.0,
            high_freq: 4000.0,
            low_ms: 0,
            mid_ms: 0,
            mid2_ms: 0,
            mid3_ms: 0,
            mid4_ms: 0,
            high_ms: 0,
        },
        filter_enabled: true,
        filter: FilterParams::DEFAULT,
        compressor_enabled: true,
        compressor: CompressorParams::DEFAULT,
        dyn_eq: DynEqParams::DEFAULT,
        ms_side_gain_db: 0.0,
        ms_mid_gain_db: 0.0,
        ms_mid_freq_hz: 2000.0,
        width: 1.0,
        width_crossover_hz: 0.0,
        width_bass_mono: 0.0,
        width_slope: 12.0,
        mono_below_hz: MONO_BELOW_BYPASS_HZ,
        output_gain_db: 0.0,
        ceiling_db: 0.0,
        balance: 0.0,
        swap_lr: false,
        invert_left: false,
        invert_right: false,
    };

    /// 返回把每个字段钳到合法域后的副本。**全定义**：任何输入（含 `NaN`/`∞`）都有返回值。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            input_gain_db: sanitise_gain_db(self.input_gain_db),
            hpf: self.hpf.sanitised(),
            eq_enabled: self.eq_enabled,
            eq: sanitise_eq(self.eq),
            filter_enabled: self.filter_enabled,
            filter: self.filter.sanitised(),
            compressor_enabled: self.compressor_enabled,
            compressor: self.compressor.sanitised(),
            dyn_eq: self.dyn_eq.sanitised(),
            ms_side_gain_db: clamp_or(self.ms_side_gain_db, -18.0, 18.0, 0.0),
            ms_mid_gain_db: sanitise_gain_db(self.ms_mid_gain_db),
            ms_mid_freq_hz: clamp_or(
                self.ms_mid_freq_hz,
                Self::MS_MID_MIN_HZ,
                Self::MS_MID_MAX_HZ,
                2000.0,
            ),
            width: clamp_or(self.width, -2.0, 2.0, 1.0),
            width_crossover_hz: clamp_or(self.width_crossover_hz, 0.0, 2000.0, 0.0),
            width_bass_mono: clamp_or(self.width_bass_mono, 0.0, 1.0, 0.0),
            width_slope: if self.width_slope.is_finite() && self.width_slope >= 18.0 {
                24.0
            } else {
                12.0
            },
            mono_below_hz: clamp_or(
                self.mono_below_hz,
                MONO_BELOW_BYPASS_HZ,
                MAX_MONO_BELOW_HZ,
                MONO_BELOW_BYPASS_HZ,
            ),
            output_gain_db: sanitise_gain_db(self.output_gain_db),
            ceiling_db: clamp_or(self.ceiling_db, -24.0, 0.0, 0.0),
            balance: clamp_or(self.balance, -1.0, 1.0, 0.0),
            swap_lr: self.swap_lr,
            invert_left: self.invert_left,
            invert_right: self.invert_right,
        }
    }
}

impl ChannelStripParams {
    /// 输出平衡/极性阶段的逐声道乘子 `(left, right)`（交换声道在采样级完成）。
    #[inline]
    #[must_use]
    pub const fn output_channel_gains(self) -> (f32, f32) {
        let balance = self.balance;
        let mut left = if balance > 0.0 { 1.0 - balance } else { 1.0 };
        let mut right = if balance < 0.0 { 1.0 + balance } else { 1.0 };
        if self.invert_left {
            left = -left;
        }
        if self.invert_right {
            right = -right;
        }
        (left, right)
    }
}

impl Default for ChannelStripParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 一条通道条：输入增益 → EQ → 滤波 → 动态 → 输出增益（顺序见模块注释 §2）。
#[derive(Clone, Copy, Debug)]
pub struct ChannelStrip {
    params: ChannelStripParams,
    sample_rate: f32,
    /// 输入增益的线性值（`db_to_gain(input_gain_db)`，构造期算一次）。
    input_gain: f32,
    /// 输出增益的线性值。
    output_gain: f32,
    /// 输出硬上限的线性值（由 `ceiling_db` 换算）。
    ceiling_gain: f32,
    side_gain: f32,
    /// 输入增益、输出增益与侧频增益的 τ ≈ 5 ms 实时平滑器。
    input_gain_smooth: ParamSmoother,
    output_gain_smooth: ParamSmoother,
    side_gain_smooth: ParamSmoother,
    /// ② 低切级状态（左右各一份，理由同 `filter_l`：biquad 的状态是逐声道递推）。
    hpf_l: Biquad,
    /// ② 低切级状态，右声道。
    hpf_r: Biquad,
    /// ③ 级状态。
    eq: ShapingEq,
    /// ④ 动态 EQ 的**侧链检波**带通（单声道，只用 `v[0]`）。
    deq_det: Biquad,
    /// ④ 动态 EQ 的立体声峰值滤波器（[`Biquad`] 内部已按左/右独立保存状态）。
    deq_l: Biquad,
    /// ④ 动态 EQ 的包络（线性，带通电平的跟随值）。
    deq_env: f32,
    /// ④ 动态 EQ 预计算起音/释音单样本衰减系数（避免每块调用两次 `libm::expf`）。
    deq_attack: f32,
    deq_release: f32,
    /// ④ 动态 EQ 阈值的线性预计算值：带通峰值不超过该阈值时直接返回 0 dB，跳过 `log10f`。
    deq_thresh_lin: f32,
    /// ④ 上一次写入 `deq_l` 的衰减量（dB），未变化时跳过 `configure_deq_peak` 三角/幂计算。
    deq_last_cut: f32,
    /// ④⁗ **M/S 中频**的峰值滤波器（`#346`）：只作用在 side/mid 分解后的 mid 上。
    ms_mid: Biquad,
    /// ④⁗ mono-maker 的 **side 高通**（`#344`）：四阶 Butterworth（两级二阶串联），状态左右共用。
    side_hp: Biquad,
    side_hp2: Biquad,
    /// 分频宽度用的 **side 低通**（二阶 Butterworth）：保留低频 side 不被 `width` 缩放。
    side_width_lp: Biquad,
    side_width_lp2: Biquad,
    /// 分频宽度的高频 side 高通（仅 `width_bass_mono > 0` 时启用，避免用 raw-lowpass 的相位残差漏低频）。
    side_width_hp: Biquad,
    side_width_hp2: Biquad,
    /// ③ 级状态，**左**声道（24 dB/oct Ladder）。
    filter_l: LadderFilter,
    /// ③ 级状态，**右**声道（24 dB/oct Ladder）。
    filter_r: LadderFilter,
    /// ③ 级 12 dB/oct 二阶 Butterworth 低通（左声道）。
    filter_lp12_l: Biquad,
    /// ③ 级 12 dB/oct 二阶 Butterworth 低通（右声道）。
    filter_lp12_r: Biquad,
    /// ④ 级状态。
    compressor: Compressor,
    /// 输入峰值（线性，自上次 `reset` 起的**联动**峰值，见 [`Self::input_peak`]）。
    input_peak: f32,
    /// 输入均方（`f64` 累加器，避免长窗口的 `f32` 精度损失）。
    input_mean_square: f64,
    /// 输出峰值（线性）。
    output_peak: f32,
    /// 输出均方（`f64` 累加器）。
    output_mean_square: f64,
    /// 自上次 `reset` 起处理过的**帧**数（RMS 的分母）。
    frames: u64,
    /// 全级滤波/包络/计量均为精确零态：全零块可直接跳过 10 级 DSP 仅推进帧计数。
    idle_silent: bool,
    /// 滤波斜率（12 ↔ 24 dB/oct）实时切换交叉淡化剩余/总帧数及源斜率标记。
    filter_xfade_rem: u32,
    filter_xfade_len: u32,
    /// 实时声场宽度与低频单声道混合的平滑状态。
    width_cur: f32,
    width_step: f32,
    width_fade_rem: u32,
    bass_mono_cur: f32,
    bass_mono_step: f32,
    bass_mono_fade_rem: u32,
    /// 输出 2×2 声道矩阵（合成 swap_lr / balance / invert_left / invert_right）的平滑状态。
    out_mat_cur: [f32; 4],
    out_mat_step: [f32; 4],
    out_mat_target: [f32; 4],
    out_mat_fade_rem: u32,
}

/// 实时模式/极性/声场切换平滑窗口（约 4 ms，按采样率缩放）。
#[inline]
fn live_fade_frames(sample_rate: f32) -> u32 {
    (sample_rate * 0.004).round().clamp(16.0, 1_024.0) as u32
}

/// 从参数计算输出 2×2 声道矩阵 `[m_ll, m_lr, m_rl, m_rr]`。
#[inline]
fn target_output_matrix(params: ChannelStripParams) -> [f32; 4] {
    let (cl, cr) = params.output_channel_gains();
    if params.swap_lr {
        [0.0, cl, cr, 0.0]
    } else {
        [cl, 0.0, 0.0, cr]
    }
}

/// 把一只 biquad 配成低切（或旁通时置为单位变换）。
fn configure_hpf(bq: &mut Biquad, sample_rate: f32, params: HpfParams) {
    if params.is_bypassed() {
        *bq = Biquad::identity();
    } else {
        bq.highpass(sample_rate, params.freq_hz, HpfParams::Q);
    }
}

/// 把检波带通配到动态 EQ 的中心频率。
fn configure_deq_detector(bq: &mut Biquad, sample_rate: f32, params: DynEqParams) {
    bq.bandpass(sample_rate, params.freq_hz, params.q);
}

/// 把一只峰值滤波器配到动态 EQ 的中心频率，增益 `gain_db`（负数是切除）。
fn configure_deq_peak(bq: &mut Biquad, sample_rate: f32, params: DynEqParams, gain_db: f32) {
    bq.peaking(sample_rate, params.freq_hz, params.q, gain_db);
}

/// 把 M/S 中频的峰值滤波器配到中心频率与增益（增益 0 ⇒ 置为单位变换）。
fn configure_ms_mid(bq: &mut Biquad, sample_rate: f32, params: ChannelStripParams) {
    if params.ms_mid_gain_db == 0.0 {
        *bq = Biquad::identity();
    } else {
        bq.peaking(
            sample_rate,
            params.ms_mid_freq_hz,
            ChannelStripParams::MS_MID_Q,
            params.ms_mid_gain_db,
        );
    }
}

/// 四阶 Butterworth 两节品质因数（低 Q + 高 Q 串联）；转折处合计 -3 dB、斜率 24 dB/oct。
const MONO_MAKER_Q1: f32 = 0.541_196_1;
const MONO_MAKER_Q2: f32 = 1.306_563;

/// 把 mono-maker 的 side 高通配到转折频率（旁通时两节均置为单位变换）。
fn configure_mono_maker(bq: &mut Biquad, bq2: &mut Biquad, sample_rate: f32, mono_below_hz: f32) {
    if mono_below_hz <= MONO_BELOW_BYPASS_HZ {
        *bq = Biquad::identity();
        *bq2 = Biquad::identity();
    } else {
        bq.highpass(sample_rate, mono_below_hz, MONO_MAKER_Q1);
        bq2.highpass(sample_rate, mono_below_hz, MONO_MAKER_Q2);
    }
}

/// 把 12 dB/oct 低通配成二阶 Butterworth。
fn configure_lp12(bq: &mut Biquad, sample_rate: f32, cutoff_hz: f32) {
    bq.lowpass(sample_rate, cutoff_hz, HpfParams::Q);
}

/// 把分频立体声宽度的 side 低通配到转折频率（0 Hz 时旁通为单位变换）。
fn configure_width_split(bq: &mut Biquad, sample_rate: f32, crossover_hz: f32) {
    if crossover_hz <= 0.0 {
        *bq = Biquad::identity();
    } else {
        bq.lowpass(sample_rate, crossover_hz, HpfParams::Q);
    }
}

/// 分频宽度的 side 高通（与低通同截止/Q；bass-mono 需要真正衰减低频而不是 raw - lowpass）。
fn configure_width_split_hp(bq: &mut Biquad, sample_rate: f32, crossover_hz: f32) {
    if crossover_hz <= 0.0 {
        *bq = Biquad::identity();
    } else {
        bq.highpass(sample_rate, crossover_hz, HpfParams::Q);
    }
}

impl ChannelStrip {
    /// ④′ 动态 EQ（`#342`）：带通检波 → 包络 → 超阈值按 [`DynEqParams::RATIO`]
    #[inline]
    fn update_deq_peak(&mut self, params: DynEqParams, amount: f32) {
        let signed = if params.upward { amount } else { -amount };
        if signed.to_bits() != self.deq_last_cut.to_bits() {
            configure_deq_peak(&mut self.deq_l, self.sample_rate, params, signed);
            self.deq_last_cut = signed;
        }
    }

    fn apply_dyn_eq(&mut self, left: &mut [f32], right: &mut [f32], frames: usize) {
        let params = self.params.dyn_eq;
        if params.is_bypassed() || frames == 0 {
            return;
        }
        if self.deq_env == 0.0
            && self.deq_det.is_state_zero()
            && self.deq_l.is_state_zero()
            && left[..frames].iter().all(|&x| x.to_bits() == 0)
            && right[..frames].iter().all(|&x| x.to_bits() == 0)
        {
            self.update_deq_peak(params, 0.0);
            return;
        }
        let mut band_l = [0.0f32; EQ_CHUNK_FRAMES];
        let mut band_r = [0.0f32; EQ_CHUNK_FRAMES];
        band_l[..frames].copy_from_slice(&left[..frames]);
        band_r[..frames].copy_from_slice(&right[..frames]);
        self.deq_det
            .process_in_place(&mut band_l, &mut band_r, frames);
        let cut = self.deq_cut_stereo(&band_l, &band_r, frames, params);
        self.update_deq_peak(params, cut);
        if cut == 0.0 && self.deq_l.is_state_zero() {
            return;
        }
        self.deq_l.process_in_place(left, right, frames);
    }

    /// ④⁗ **M/S 中频**（`#346`）：一帧的 M/S 分解 → **只**给 mid 过一只峰值滤波器 →
    #[inline]
    fn mid_make(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.params.ms_mid_gain_db == 0.0 {
            return (l, r);
        }
        let mid = 0.5 * (l + r);
        let side = 0.5 * (l - r);
        let mut m = [mid];
        self.ms_mid.process_mono_in_place(&mut m, 1);
        (m[0] + side, m[0] - side)
    }

    /// ④⁗ mono-maker（`#344`）：一帧的 M/S 分解 → side 去掉低频 → 合成回去。
    #[inline]
    fn mono_make(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.params.mono_below_hz <= MONO_BELOW_BYPASS_HZ {
            return (l, r);
        }
        let mid = 0.5 * (l + r);
        let mut side = [0.5 * (l - r)];
        self.side_hp.process_mono_in_place(&mut side, 1);
        self.side_hp2.process_mono_in_place(&mut side, 1);
        (mid + side[0], mid - side[0])
    }

    /// ④′ 动态 EQ（**键检波**，`#345`）：与 [`Self::apply_dyn_eq`] 逐条相同，
    fn apply_dyn_eq_keyed(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        key_left: &[f32],
        key_right: &[f32],
        frames: usize,
    ) {
        let params = self.params.dyn_eq;
        if params.is_bypassed() || frames == 0 {
            return;
        }
        if self.deq_env == 0.0
            && self.deq_det.is_state_zero()
            && self.deq_l.is_state_zero()
            && key_left[..frames].iter().all(|&x| x.to_bits() == 0)
            && key_right[..frames].iter().all(|&x| x.to_bits() == 0)
        {
            self.update_deq_peak(params, 0.0);
            return;
        }
        let mut band_l = [0.0f32; EQ_CHUNK_FRAMES];
        let mut band_r = [0.0f32; EQ_CHUNK_FRAMES];
        band_l[..frames].copy_from_slice(&key_left[..frames]);
        band_r[..frames].copy_from_slice(&key_right[..frames]);
        self.deq_det
            .process_in_place(&mut band_l, &mut band_r, frames);
        let cut = self.deq_cut_stereo(&band_l, &band_r, frames, params);
        self.update_deq_peak(params, cut);
        if cut == 0.0 && self.deq_l.is_state_zero() {
            return;
        }
        self.deq_l.process_in_place(left, right, frames);
    }

    /// 立体声联动检波：每帧取左右带通输出的峰值 `max(|L|, |R|)` 推进包络，
    /// 避免硬声像低估（−6 dB）及反相宽声场抵消，同时在 `L == R` 时与单声道逐位一致。
    fn deq_cut_stereo(
        &mut self,
        band_l: &[f32],
        band_r: &[f32],
        frames: usize,
        params: DynEqParams,
    ) -> f32 {
        let attack = self.deq_attack;
        let release = self.deq_release;
        let mut env = self.deq_env;
        let mut peak = 0.0f32;
        for (&xl, &xr) in band_l.iter().zip(band_r.iter()).take(frames) {
            let level = xl.abs().max(xr.abs());
            let coeff = if level > env { attack } else { release };
            env = coeff * env + (1.0 - coeff) * level;
            if env < f32::MIN_POSITIVE {
                env = 0.0;
            }
            if env > peak {
                peak = env;
            }
        }
        self.deq_env = if env.is_finite() { env } else { 0.0 };

        if peak <= self.deq_thresh_lin.max(1.0e-9) {
            return 0.0;
        }
        let level_db = 20.0 * libm::log10f(peak);
        let over = (level_db - params.threshold_db).max(0.0);
        (over * (1.0 - 1.0 / params.ratio.max(1.0))).min(params.max_cut_db)
    }

    /// 把一段**已经过带通**的检波信号换算成衰减量（dB，正数）。
    fn deq_cut(&mut self, band: &[f32], frames: usize, params: DynEqParams) -> f32 {
        let attack = self.deq_attack;
        let release = self.deq_release;
        let mut env = self.deq_env;
        let mut peak = 0.0f32;
        for &x in band.iter().take(frames) {
            let level = x.abs();
            let coeff = if level > env { attack } else { release };
            env = coeff * env + (1.0 - coeff) * level;
            if env < f32::MIN_POSITIVE {
                env = 0.0;
            }
            if env > peak {
                peak = env;
            }
        }
        self.deq_env = if env.is_finite() { env } else { 0.0 };

        if peak <= self.deq_thresh_lin.max(1.0e-9) {
            return 0.0;
        }
        let level_db = 20.0 * libm::log10f(peak);
        let over = (level_db - params.threshold_db).max(0.0);
        (over * (1.0 - 1.0 / params.ratio.max(1.0))).min(params.max_cut_db)
    }

    /// 单声道版的 [`Self::apply_dyn_eq`]：检波与处理都只看这一路。
    fn apply_dyn_eq_mono(&mut self, samples: &mut [f32], frames: usize) {
        let params = self.params.dyn_eq;
        if params.is_bypassed() || frames == 0 {
            return;
        }
        if self.deq_env == 0.0
            && self.deq_det.is_state_zero()
            && self.deq_l.is_state_zero()
            && samples[..frames].iter().all(|&x| x.to_bits() == 0)
        {
            self.update_deq_peak(params, 0.0);
            return;
        }
        let mut band = [0.0f32; EQ_CHUNK_FRAMES];
        band[..frames].copy_from_slice(&samples[..frames]);
        self.deq_det.process_mono_in_place(&mut band, frames);
        let cut = self.deq_cut(&band, frames, params);
        self.update_deq_peak(params, cut);
        if cut == 0.0 && self.deq_l.is_state_zero() {
            return;
        }
        self.deq_l.process_mono_in_place(samples, frames);
    }

    /// 单声道动态 EQ（键检波，`#345`）：检波读 `key`，处理施加在 `samples` 上。
    fn apply_dyn_eq_keyed_mono(&mut self, samples: &mut [f32], key: &[f32], frames: usize) {
        let params = self.params.dyn_eq;
        if params.is_bypassed() || frames == 0 {
            return;
        }
        if self.deq_env == 0.0
            && self.deq_det.is_state_zero()
            && self.deq_l.is_state_zero()
            && key[..frames].iter().all(|&x| x.to_bits() == 0)
        {
            self.update_deq_peak(params, 0.0);
            return;
        }
        let mut band = [0.0f32; EQ_CHUNK_FRAMES];
        band[..frames].copy_from_slice(&key[..frames]);
        self.deq_det.process_mono_in_place(&mut band, frames);
        let cut = self.deq_cut(&band, frames, params);
        self.update_deq_peak(params, cut);
        if cut == 0.0 && self.deq_l.is_state_zero() {
            return;
        }
        self.deq_l.process_mono_in_place(samples, frames);
    }

    /// 构造。非法参数与非法采样率在这里被钳到合法域（[`ChannelStripParams::sanitised`]）。
    #[must_use]
    pub fn new(params: ChannelStripParams, sample_rate: f32) -> Self {
        let sample_rate = sanitise_sample_rate(sample_rate);
        let params = params.sanitised();
        let mut filter_l = LadderFilter::new();
        let mut filter_r = LadderFilter::new();
        let (cutoff, resonance, drive) = (
            params.filter.cutoff_hz,
            params.filter.resonance,
            params.filter.drive,
        );
        filter_l.configure(sample_rate, cutoff, resonance, drive);
        filter_r.configure(sample_rate, cutoff, resonance, drive);
        let mut filter_lp12_l = Biquad::identity();
        let mut filter_lp12_r = Biquad::identity();
        configure_lp12(&mut filter_lp12_l, sample_rate, cutoff);
        configure_lp12(&mut filter_lp12_r, sample_rate, cutoff);
        let mut hpf_l = Biquad::identity();
        let mut hpf_r = Biquad::identity();
        configure_hpf(&mut hpf_l, sample_rate, params.hpf);
        configure_hpf(&mut hpf_r, sample_rate, params.hpf);
        let mut deq_det = Biquad::identity();
        configure_deq_detector(&mut deq_det, sample_rate, params.dyn_eq);
        let mut deq_l = Biquad::identity();
        configure_deq_peak(&mut deq_l, sample_rate, params.dyn_eq, 0.0);
        let mut side_hp = Biquad::identity();
        let mut side_hp2 = Biquad::identity();
        configure_mono_maker(
            &mut side_hp,
            &mut side_hp2,
            sample_rate,
            params.mono_below_hz,
        );
        let mut side_width_lp = Biquad::identity();
        let mut side_width_lp2 = Biquad::identity();
        let mut side_width_hp = Biquad::identity();
        let mut side_width_hp2 = Biquad::identity();
        configure_width_split(&mut side_width_lp, sample_rate, params.width_crossover_hz);
        configure_width_split_hp(&mut side_width_hp, sample_rate, params.width_crossover_hz);
        if params.width_slope >= 18.0 {
            configure_width_split(&mut side_width_lp2, sample_rate, params.width_crossover_hz);
            configure_width_split_hp(&mut side_width_hp2, sample_rate, params.width_crossover_hz);
        }
        let mut ms_mid = Biquad::identity();
        configure_ms_mid(&mut ms_mid, sample_rate, params);
        let input_gain = db_to_gain(params.input_gain_db);
        let output_gain = db_to_gain(params.output_gain_db);
        let side_gain = db_to_gain(params.ms_side_gain_db);
        let mut input_gain_smooth = ParamSmoother::with_default_time(sample_rate);
        input_gain_smooth.snap_to(input_gain);
        let mut output_gain_smooth = ParamSmoother::with_default_time(sample_rate);
        output_gain_smooth.snap_to(output_gain);
        let mut side_gain_smooth = ParamSmoother::with_default_time(sample_rate);
        side_gain_smooth.snap_to(side_gain);
        Self {
            input_gain,
            idle_silent: true,
            output_gain,
            ceiling_gain: db_to_gain(params.ceiling_db),
            side_gain,
            input_gain_smooth,
            output_gain_smooth,
            side_gain_smooth,
            hpf_l,
            hpf_r,
            eq: ShapingEq::new(),
            deq_det,
            deq_l,
            deq_env: 0.0,
            deq_attack: libm::expf(
                -1.0 / ((params.dyn_eq.attack_ms * 0.001) * sample_rate).max(1.0),
            ),
            deq_release: libm::expf(
                -1.0 / ((params.dyn_eq.release_ms * 0.001) * sample_rate).max(1.0),
            ),
            deq_thresh_lin: db_to_gain(params.dyn_eq.threshold_db),
            deq_last_cut: 0.0,
            ms_mid,
            side_hp,
            side_hp2,
            side_width_lp,
            side_width_lp2,
            side_width_hp,
            side_width_hp2,
            filter_l,
            filter_r,
            filter_lp12_l,
            filter_lp12_r,
            compressor: Compressor::new(params.compressor, sample_rate),
            input_peak: 0.0,
            input_mean_square: 0.0,
            output_peak: 0.0,
            output_mean_square: 0.0,
            frames: 0,
            filter_xfade_rem: 0,
            filter_xfade_len: 1,
            width_cur: params.width,
            width_step: 0.0,
            width_fade_rem: 0,
            bass_mono_cur: params.width_bass_mono,
            bass_mono_step: 0.0,
            bass_mono_fade_rem: 0,
            out_mat_cur: target_output_matrix(params),
            out_mat_step: [0.0; 4],
            out_mat_target: target_output_matrix(params),
            out_mat_fade_rem: 0,
            params,
            sample_rate,
        }
    }

    /// 换参数。**不清状态**（与 [`Compressor::set_params`] 同纪律）。
    pub fn set_params(&mut self, params: ChannelStripParams) {
        let params = params.sanitised();
        if params == self.params {
            return;
        }
        let live = self.frames > 0 && !self.idle_silent;
        if params.input_gain_db != self.params.input_gain_db {
            self.input_gain = db_to_gain(params.input_gain_db);
            if live {
                self.input_gain_smooth.set_target(self.input_gain);
            } else {
                self.input_gain_smooth.snap_to(self.input_gain);
            }
        }
        if params.output_gain_db != self.params.output_gain_db {
            self.output_gain = db_to_gain(params.output_gain_db);
            if live {
                self.output_gain_smooth.set_target(self.output_gain);
            } else {
                self.output_gain_smooth.snap_to(self.output_gain);
            }
        }
        if params.ceiling_db != self.params.ceiling_db {
            self.ceiling_gain = db_to_gain(params.ceiling_db);
        }
        if params.ms_side_gain_db != self.params.ms_side_gain_db {
            self.side_gain = db_to_gain(params.ms_side_gain_db);
            if live {
                self.side_gain_smooth.set_target(self.side_gain);
            } else {
                self.side_gain_smooth.snap_to(self.side_gain);
            }
        }
        if params.filter != self.params.filter {
            let (cutoff, resonance, drive) = (
                params.filter.cutoff_hz,
                params.filter.resonance,
                params.filter.drive,
            );
            self.filter_l
                .configure(self.sample_rate, cutoff, resonance, drive);
            self.filter_r.copy_coeffs_from(&self.filter_l);
            configure_lp12(&mut self.filter_lp12_l, self.sample_rate, cutoff);
            configure_lp12(&mut self.filter_lp12_r, self.sample_rate, cutoff);
        }
        if params.compressor != self.params.compressor {
            self.compressor.set_params(params.compressor);
        }
        if params.hpf != self.params.hpf {
            configure_hpf(&mut self.hpf_l, self.sample_rate, params.hpf);
            configure_hpf(&mut self.hpf_r, self.sample_rate, params.hpf);
        }
        if params.dyn_eq.freq_hz != self.params.dyn_eq.freq_hz
            || params.dyn_eq.q != self.params.dyn_eq.q
        {
            configure_deq_detector(&mut self.deq_det, self.sample_rate, params.dyn_eq);
            self.deq_last_cut = f32::NAN;
        }
        if params.dyn_eq.attack_ms != self.params.dyn_eq.attack_ms {
            self.deq_attack =
                libm::expf(-1.0 / ((params.dyn_eq.attack_ms * 0.001) * self.sample_rate).max(1.0));
        }
        if params.dyn_eq.release_ms != self.params.dyn_eq.release_ms {
            self.deq_release =
                libm::expf(-1.0 / ((params.dyn_eq.release_ms * 0.001) * self.sample_rate).max(1.0));
        }
        if params.dyn_eq.threshold_db != self.params.dyn_eq.threshold_db {
            self.deq_thresh_lin = db_to_gain(params.dyn_eq.threshold_db);
        }
        if params.dyn_eq.is_bypassed() {
            self.deq_env = 0.0;
        }
        if params.mono_below_hz != self.params.mono_below_hz {
            configure_mono_maker(
                &mut self.side_hp,
                &mut self.side_hp2,
                self.sample_rate,
                params.mono_below_hz,
            );
        }
        if params.width_crossover_hz != self.params.width_crossover_hz
            || params.width_slope != self.params.width_slope
        {
            configure_width_split(
                &mut self.side_width_lp,
                self.sample_rate,
                params.width_crossover_hz,
            );
            configure_width_split_hp(
                &mut self.side_width_hp,
                self.sample_rate,
                params.width_crossover_hz,
            );
            if params.width_slope >= 18.0 {
                configure_width_split(
                    &mut self.side_width_lp2,
                    self.sample_rate,
                    params.width_crossover_hz,
                );
                configure_width_split_hp(
                    &mut self.side_width_hp2,
                    self.sample_rate,
                    params.width_crossover_hz,
                );
            } else {
                self.side_width_lp2 = Biquad::identity();
                self.side_width_hp2 = Biquad::identity();
            }
        }
        if params.ms_mid_gain_db != self.params.ms_mid_gain_db
            || params.ms_mid_freq_hz != self.params.ms_mid_freq_hz
        {
            configure_ms_mid(&mut self.ms_mid, self.sample_rate, params);
        }
        let fade_len = live_fade_frames(self.sample_rate);
        let inv_fade = 1.0 / fade_len as f32;

        // 12 ↔ 24 dB/oct 滤波斜率实时切换：清空切入滤波器陈旧状态并做 4 ms 交叉淡化。
        if live
            && params.filter_enabled
            && self.params.filter_enabled
            && params.filter.is_12db() != self.params.filter.is_12db()
        {
            if params.filter.is_12db() {
                self.filter_lp12_l.clear_state();
                self.filter_lp12_r.clear_state();
            } else {
                self.filter_l.reset();
                self.filter_r.reset();
            }
            self.filter_xfade_len = fade_len;
            self.filter_xfade_rem = fade_len;
        } else if !params.filter_enabled || !live {
            self.filter_xfade_rem = 0;
        }

        // width / width_bass_mono 实时平滑。
        if !live {
            self.width_cur = params.width;
            self.width_step = 0.0;
            self.width_fade_rem = 0;
            self.bass_mono_cur = params.width_bass_mono;
            self.bass_mono_step = 0.0;
            self.bass_mono_fade_rem = 0;
        } else {
            if (params.width - self.width_cur).abs() > 1e-6 {
                self.width_step = (params.width - self.width_cur) * inv_fade;
                self.width_fade_rem = fade_len;
            }
            if (params.width_bass_mono - self.bass_mono_cur).abs() > 1e-6 {
                self.bass_mono_step = (params.width_bass_mono - self.bass_mono_cur) * inv_fade;
                self.bass_mono_fade_rem = fade_len;
            }
        }

        // 输出 2×2 声道矩阵（极性/互换/平衡）实时平滑。
        let new_mat = target_output_matrix(params);
        if !live {
            self.out_mat_cur = new_mat;
            self.out_mat_step = [0.0; 4];
            self.out_mat_target = new_mat;
            self.out_mat_fade_rem = 0;
        } else if new_mat != self.out_mat_target {
            self.out_mat_target = new_mat;
            for k in 0..4 {
                self.out_mat_step[k] = (new_mat[k] - self.out_mat_cur[k]) * inv_fade;
            }
            self.out_mat_fade_rem = fade_len;
        }

        self.params = params;
        if !self.all_states_zero() {
            self.idle_silent = false;
        }
    }

    /// 只换**输出增益的线性值**：实时音频流中经 τ ≈ 5 ms 平滑器过渡，⛔ 不重算任何滤波系数。
    pub fn set_output_gain(&mut self, gain: f32) {
        let gain = if gain.is_finite() { gain } else { 1.0 };
        self.output_gain = gain;
        if self.frames > 0 && !self.idle_silent {
            self.output_gain_smooth.set_target(gain);
        } else {
            self.output_gain_smooth.snap_to(gain);
        }
    }

    /// 此刻**实际生效**的输出增益线性值（自动化落点之后的那一份）。
    #[must_use]
    pub const fn output_gain(&self) -> f32 {
        self.output_gain
    }

    /// 换采样率。**不清状态**（与 [`Compressor::set_sample_rate`] 同纪律），但所有
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sample_rate = sanitise_sample_rate(sample_rate);
        self.sample_rate = sample_rate;
        let (cutoff, resonance, drive) = (
            self.params.filter.cutoff_hz,
            self.params.filter.resonance,
            self.params.filter.drive,
        );
        self.filter_l
            .configure(sample_rate, cutoff, resonance, drive);
        self.filter_r
            .configure(sample_rate, cutoff, resonance, drive);
        configure_lp12(&mut self.filter_lp12_l, sample_rate, cutoff);
        configure_lp12(&mut self.filter_lp12_r, sample_rate, cutoff);
        self.compressor.set_sample_rate(sample_rate);
        configure_hpf(&mut self.hpf_l, sample_rate, self.params.hpf);
        configure_hpf(&mut self.hpf_r, sample_rate, self.params.hpf);
        configure_deq_detector(&mut self.deq_det, sample_rate, self.params.dyn_eq);
        configure_deq_peak(&mut self.deq_l, sample_rate, self.params.dyn_eq, 0.0);
        self.deq_attack =
            libm::expf(-1.0 / ((self.params.dyn_eq.attack_ms * 0.001) * sample_rate).max(1.0));
        self.deq_release =
            libm::expf(-1.0 / ((self.params.dyn_eq.release_ms * 0.001) * sample_rate).max(1.0));
        self.deq_thresh_lin = db_to_gain(self.params.dyn_eq.threshold_db);
        self.deq_last_cut = 0.0;
        configure_mono_maker(
            &mut self.side_hp,
            &mut self.side_hp2,
            sample_rate,
            self.params.mono_below_hz,
        );
        configure_width_split(
            &mut self.side_width_lp,
            sample_rate,
            self.params.width_crossover_hz,
        );
        configure_width_split_hp(
            &mut self.side_width_hp,
            sample_rate,
            self.params.width_crossover_hz,
        );
        if self.params.width_slope >= 18.0 {
            configure_width_split(
                &mut self.side_width_lp2,
                sample_rate,
                self.params.width_crossover_hz,
            );
            configure_width_split_hp(
                &mut self.side_width_hp2,
                sample_rate,
                self.params.width_crossover_hz,
            );
        } else {
            self.side_width_lp2 = Biquad::identity();
            self.side_width_hp2 = Biquad::identity();
        }
        configure_ms_mid(&mut self.ms_mid, sample_rate, self.params);
        self.input_gain_smooth.set_sample_rate(sample_rate);
        self.output_gain_smooth.set_sample_rate(sample_rate);
        self.side_gain_smooth.set_sample_rate(sample_rate);
    }

    /// 清空**全部**状态与**全部**计量读数（EQ、滤波、压缩器、低切、动态 EQ、
    pub fn reset(&mut self) {
        self.eq.reset();
        self.filter_l.reset();
        self.filter_r.reset();
        self.filter_lp12_l.clear_state();
        self.filter_lp12_r.clear_state();
        self.compressor.reset();
        self.hpf_l.clear_state();
        self.hpf_r.clear_state();
        self.deq_det.clear_state();
        self.deq_l.clear_state();
        self.deq_env = 0.0;
        self.side_hp.clear_state();
        self.side_hp2.clear_state();
        self.side_width_lp.clear_state();
        self.side_width_lp2.clear_state();
        self.side_width_hp.clear_state();
        self.side_width_hp2.clear_state();
        self.ms_mid.clear_state();
        self.input_peak = 0.0;
        self.input_mean_square = 0.0;
        self.output_peak = 0.0;
        self.output_mean_square = 0.0;
        self.frames = 0;
        self.idle_silent = true;
        self.filter_xfade_rem = 0;
        self.width_cur = self.params.width;
        self.width_step = 0.0;
        self.width_fade_rem = 0;
        self.bass_mono_cur = self.params.width_bass_mono;
        self.bass_mono_step = 0.0;
        self.bass_mono_fade_rem = 0;
        let mat = target_output_matrix(self.params);
        self.out_mat_cur = mat;
        self.out_mat_step = [0.0; 4];
        self.out_mat_target = mat;
        self.out_mat_fade_rem = 0;
        self.input_gain_smooth.snap_to(self.input_gain);
        self.output_gain_smooth.snap_to(self.output_gain);
        self.side_gain_smooth.snap_to(self.side_gain);
    }

    /// 所有启用的有状态级是否均已衰减归零（满足时后续全零块可重入 `idle_silent` 快速路径）。
    #[inline]
    fn all_states_zero(&self) -> bool {
        (self.params.hpf.is_bypassed() || self.hpf_l.is_state_zero())
            && (!self.params.eq_enabled || self.eq.is_state_zero())
            && (self.params.dyn_eq.is_bypassed()
                || (self.deq_env == 0.0
                    && self.deq_det.is_state_zero()
                    && self.deq_l.is_state_zero()))
            && (!self.params.filter_enabled
                || (if self.params.filter.is_12db() {
                    self.filter_lp12_l.is_state_zero() && self.filter_lp12_r.is_state_zero()
                } else {
                    self.filter_l.is_state_zero() && self.filter_r.is_state_zero()
                }))
            && (!self.params.compressor_enabled || self.compressor.is_idle_silent())
            && (self.params.ms_mid_gain_db == 0.0 || self.ms_mid.is_state_zero())
            && (self.params.mono_below_hz == 0.0
                || (self.side_hp.is_state_zero() && self.side_hp2.is_state_zero()))
            && (self.params.width_crossover_hz == 0.0
                || (self.params.width == 1.0 && self.params.width_bass_mono == 0.0)
                || (self.side_width_lp.is_state_zero()
                    && self.side_width_lp2.is_state_zero()
                    && self.side_width_hp.is_state_zero()
                    && self.side_width_hp2.is_state_zero()))
            && self.filter_xfade_rem == 0
            && self.width_fade_rem == 0
            && self.bass_mono_fade_rem == 0
            && self.out_mat_fade_rem == 0
            && self.input_gain_smooth.is_settled()
            && self.output_gain_smooth.is_settled()
            && self.side_gain_smooth.is_settled()
    }

    /// 当前参数（已钳制后的副本）。
    #[must_use]
    pub const fn params(&self) -> ChannelStripParams {
        self.params
    }

    /// 当前采样率（已钳制）。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 本器件的延迟：**恒为 `0`**。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        0
    }

    /// 原地处理一个立体声块，返回处理的**帧**数。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        let frames = left.len().min(right.len());
        if self.idle_silent {
            let all_zero = left[..frames]
                .iter()
                .zip(right[..frames].iter())
                .all(|(&l, &r)| finite_or_zero(l) == 0.0 && finite_or_zero(r) == 0.0);
            if all_zero {
                left[..frames].fill(0.0);
                right[..frames].fill(0.0);
                self.frames = self.frames.saturating_add(frames as u64);
                return frames;
            }
            self.idle_silent = false;
        }
        let mut start = 0usize;
        while start < frames {
            let n = EQ_CHUNK_FRAMES.min(frames - start);
            let end = start + n;
            let l_chunk = &mut left[start..end];
            let r_chunk = &mut right[start..end];
            self.observe_input_block(l_chunk, r_chunk);
            if !self.params.hpf.is_bypassed() {
                self.hpf_l.process_in_place(l_chunk, r_chunk, n);
            }
            if self.params.eq_enabled {
                self.eq
                    .process_in_place(l_chunk, r_chunk, self.params.eq, self.sample_rate);
            }
            self.apply_dyn_eq(l_chunk, r_chunk, n);
            self.process_stereo_post_dyn_eq(l_chunk, r_chunk, None);
            start = end;
        }
        if frames > 0
            && left[frames - 1] == 0.0
            && right[frames - 1] == 0.0
            && self.all_states_zero()
        {
            self.idle_silent = true;
        }
        frames
    }

    /// 原地处理一个立体声块（键模式），返回处理的样本数。
    pub fn process_stereo_with_key(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        key_left: &[f32],
        key_right: &[f32],
    ) -> usize {
        self.idle_silent = false;
        let frames = left
            .len()
            .min(right.len())
            .min(key_left.len())
            .min(key_right.len());
        let mut start = 0usize;
        while start < frames {
            let n = EQ_CHUNK_FRAMES.min(frames - start);
            let end = start + n;
            let l_chunk = &mut left[start..end];
            let r_chunk = &mut right[start..end];
            self.observe_input_block(l_chunk, r_chunk);
            if !self.params.hpf.is_bypassed() {
                self.hpf_l.process_in_place(l_chunk, r_chunk, n);
            }
            if self.params.eq_enabled {
                self.eq
                    .process_in_place(l_chunk, r_chunk, self.params.eq, self.sample_rate);
            }
            self.apply_dyn_eq_keyed(
                l_chunk,
                r_chunk,
                &key_left[start..end],
                &key_right[start..end],
                n,
            );
            self.process_stereo_post_dyn_eq(
                l_chunk,
                r_chunk,
                Some((&key_left[start..end], &key_right[start..end])),
            );
            start = end;
        }
        frames
    }

    /// ① 单声道块级输入清洗 + 输入计量 + 输入增益（与逐帧 `observe_input(*s, *s)` 逐位一致）。
    #[inline]
    fn observe_input_mono_block(&mut self, samples: &mut [f32]) {
        let mut peak = self.input_peak;
        let mut ms = self.input_mean_square;
        if self.input_gain_smooth.is_settled() {
            let input_gain = self.input_gain_smooth.value();
            for slot in samples.iter_mut() {
                let l = sanitize_sample(*slot);
                let p = l.abs();
                if p > peak {
                    peak = p;
                }
                ms += f64::from(l * l);
                *slot = l * input_gain;
            }
        } else {
            for slot in samples.iter_mut() {
                let l = sanitize_sample(*slot);
                let p = l.abs();
                if p > peak {
                    peak = p;
                }
                ms += f64::from(l * l);
                *slot = l * self.input_gain_smooth.process();
            }
        }
        self.input_peak = peak;
        self.input_mean_square = ms;
        self.frames = self.frames.saturating_add(samples.len() as u64);
    }

    /// 单声道块级执行动态 EQ 之后的全部级（与逐帧 `render_frame(*s, *s)` 逐位一致）。
    fn process_mono_post_dyn_eq(&mut self, samples: &mut [f32]) {
        let n = samples.len();
        if self.params.filter_enabled {
            if self.filter_xfade_rem > 0 {
                let mut lp12 = [0.0f32; EQ_CHUNK_FRAMES];
                let mut lad = [0.0f32; EQ_CHUNK_FRAMES];
                lp12[..n].copy_from_slice(samples);
                lad[..n].copy_from_slice(samples);
                self.filter_lp12_l.process_mono_in_place(&mut lp12, n);
                let mut r_scratch = [0.0f32; EQ_CHUNK_FRAMES];
                r_scratch[..n].copy_from_slice(samples);
                self.filter_lp12_r.process_mono_in_place(&mut r_scratch, n);
                self.filter_l.process_block_exact(&mut lad[..n]);
                self.filter_r.copy_state_from(&self.filter_l);
                let inv_len = 1.0 / self.filter_xfade_len.max(1) as f32;
                let to_12 = self.params.filter.is_12db();
                for i in 0..n {
                    let (old_s, new_s) = if to_12 {
                        (lad[i], lp12[i])
                    } else {
                        (lp12[i], lad[i])
                    };
                    if self.filter_xfade_rem > 0 {
                        let u = 1.0 - (self.filter_xfade_rem as f32 - 0.5) * inv_len;
                        let t = u * u * (3.0 - 2.0 * u);
                        samples[i] = old_s + (new_s - old_s) * t;
                        self.filter_xfade_rem -= 1;
                    } else {
                        samples[i] = new_s;
                    }
                }
            } else if self.params.filter.is_12db() {
                let mut r_scratch = [0.0f32; EQ_CHUNK_FRAMES];
                r_scratch[..n].copy_from_slice(samples);
                self.filter_lp12_l.process_mono_in_place(samples, n);
                self.filter_lp12_r
                    .process_mono_in_place(&mut r_scratch[..n], n);
            } else if self.filter_l.state_eq(&self.filter_r) {
                self.filter_l.process_block_exact(samples);
                self.filter_r.copy_state_from(&self.filter_l);
            } else {
                let mut r_scratch = [0.0f32; EQ_CHUNK_FRAMES];
                r_scratch[..n].copy_from_slice(samples);
                self.filter_l.process_block_exact(samples);
                self.filter_r.process_block_exact(&mut r_scratch[..n]);
            }
        }
        if self.params.compressor_enabled {
            self.compressor.process_mono(samples);
        }
        if self.params.ms_mid_gain_db != 0.0 {
            self.ms_mid.process_mono_in_place(samples, n);
        }
        if self.params.mono_below_hz > MONO_BELOW_BYPASS_HZ {
            let mut side_buf = [0.0f32; EQ_CHUNK_FRAMES];
            self.side_hp.process_mono_in_place(&mut side_buf, n);
            self.side_hp2.process_mono_in_place(&mut side_buf, n);
            for (slot, &side) in samples.iter_mut().zip(&side_buf[..n]) {
                *slot += side;
            }
        }
        let polarity_source = if self.params.swap_lr {
            self.params.invert_right
        } else {
            self.params.invert_left
        };
        let mut out_peak = self.output_peak;
        let mut out_ms = self.output_mean_square;
        if self.out_mat_fade_rem == 0 && self.output_gain_smooth.is_settled() {
            let output_gain =
                self.output_gain_smooth.value() * if polarity_source { -1.0 } else { 1.0 };
            for slot in samples.iter_mut() {
                let l = finite_or_zero(*slot * output_gain)
                    .clamp(-self.ceiling_gain, self.ceiling_gain);
                let p = l.abs();
                if p > out_peak {
                    out_peak = p;
                }
                out_ms += f64::from(l * l);
                *slot = l;
            }
        } else {
            for slot in samples.iter_mut() {
                if self.out_mat_fade_rem > 0 {
                    for k in 0..4 {
                        self.out_mat_cur[k] += self.out_mat_step[k];
                    }
                    self.out_mat_fade_rem -= 1;
                    if self.out_mat_fade_rem == 0 {
                        self.out_mat_cur = self.out_mat_target;
                    }
                }
                let mono_pol = self.out_mat_cur[0] + self.out_mat_cur[1];
                let og = self.output_gain_smooth.process();
                let l = finite_or_zero(*slot * og * mono_pol)
                    .clamp(-self.ceiling_gain, self.ceiling_gain);
                let p = l.abs();
                if p > out_peak {
                    out_peak = p;
                }
                out_ms += f64::from(l * l);
                *slot = l;
            }
        }
        self.output_peak = out_peak;
        self.output_mean_square = out_ms;
    }

    /// ① 块级输入清洗 + 输入计量 + 输入增益（与逐帧 `observe_input` + `* input_gain` 逐位一致）。
    #[inline]
    fn observe_input_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        let mut peak = self.input_peak;
        let mut ms = self.input_mean_square;
        if self.input_gain_smooth.is_settled() {
            let input_gain = self.input_gain_smooth.value();
            for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
                let l = sanitize_sample(*l_slot);
                let r = sanitize_sample(*r_slot);
                let p = l.abs().max(r.abs());
                if p > peak {
                    peak = p;
                }
                ms += f64::from((l * l).max(r * r));
                *l_slot = l * input_gain;
                *r_slot = r * input_gain;
            }
        } else {
            for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
                let l = sanitize_sample(*l_slot);
                let r = sanitize_sample(*r_slot);
                let p = l.abs().max(r.abs());
                if p > peak {
                    peak = p;
                }
                ms += f64::from((l * l).max(r * r));
                let g = self.input_gain_smooth.process();
                *l_slot = l * g;
                *r_slot = r * g;
            }
        }
        self.input_peak = peak;
        self.input_mean_square = ms;
        self.frames = self.frames.saturating_add(left.len() as u64);
    }

    /// 块级执行动态 EQ 之后的全部立体声级：滤波 → 压缩 → 宽度 → M/S 中频 → mono-maker → 输出增益与计量。
    fn process_stereo_post_dyn_eq(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        key: Option<(&[f32], &[f32])>,
    ) {
        let n = left.len();
        if self.params.filter_enabled {
            if self.filter_xfade_rem > 0 {
                let mut lp12_l = [0.0f32; EQ_CHUNK_FRAMES];
                let mut lp12_r = [0.0f32; EQ_CHUNK_FRAMES];
                let mut lad_l = [0.0f32; EQ_CHUNK_FRAMES];
                let mut lad_r = [0.0f32; EQ_CHUNK_FRAMES];
                lp12_l[..n].copy_from_slice(&left[..n]);
                lp12_r[..n].copy_from_slice(&right[..n]);
                lad_l[..n].copy_from_slice(&left[..n]);
                lad_r[..n].copy_from_slice(&right[..n]);
                self.filter_lp12_l.process_mono_in_place(&mut lp12_l, n);
                self.filter_lp12_r.process_mono_in_place(&mut lp12_r, n);
                LadderFilter::process_stereo_block(
                    &mut self.filter_l,
                    &mut self.filter_r,
                    &mut lad_l[..n],
                    &mut lad_r[..n],
                );
                let inv_len = 1.0 / self.filter_xfade_len.max(1) as f32;
                let to_12 = self.params.filter.is_12db();
                for i in 0..n {
                    let (old_l, new_l, old_r, new_r) = if to_12 {
                        (lad_l[i], lp12_l[i], lad_r[i], lp12_r[i])
                    } else {
                        (lp12_l[i], lad_l[i], lp12_r[i], lad_r[i])
                    };
                    if self.filter_xfade_rem > 0 {
                        let u = 1.0 - (self.filter_xfade_rem as f32 - 0.5) * inv_len;
                        let t = u * u * (3.0 - 2.0 * u);
                        left[i] = old_l + (new_l - old_l) * t;
                        right[i] = old_r + (new_r - old_r) * t;
                        self.filter_xfade_rem -= 1;
                    } else {
                        left[i] = new_l;
                        right[i] = new_r;
                    }
                }
            } else if self.params.filter.is_12db() {
                self.filter_lp12_l.process_mono_in_place(left, n);
                self.filter_lp12_r.process_mono_in_place(right, n);
            } else {
                LadderFilter::process_stereo_block(
                    &mut self.filter_l,
                    &mut self.filter_r,
                    left,
                    right,
                );
            }
        }
        if self.params.compressor_enabled {
            match key {
                Some((kl, kr)) => self
                    .compressor
                    .process_stereo_with_key_block(left, right, kl, kr),
                None => self.compressor.process_stereo_block(left, right),
            }
        }
        let width_active = self.params.width != 1.0
            || self.width_fade_rem > 0
            || ((self.params.width_bass_mono != 0.0 || self.bass_mono_fade_rem > 0)
                && self.params.width_crossover_hz > 0.0);
        if width_active {
            if self.params.width_crossover_hz > 0.0 {
                let mut side_lo = [0.0f32; EQ_CHUNK_FRAMES];
                let mut side_raw = [0.0f32; EQ_CHUNK_FRAMES];
                let mut side_hi = [0.0f32; EQ_CHUNK_FRAMES];
                for ((&l, &r), (sr_slot, sl_slot)) in left[..n]
                    .iter()
                    .zip(&right[..n])
                    .zip(side_raw[..n].iter_mut().zip(&mut side_lo[..n]))
                {
                    let s = 0.5 * (l - r);
                    *sr_slot = s;
                    *sl_slot = s;
                }
                self.side_width_lp.process_mono_in_place(&mut side_lo, n);
                if self.params.width_slope >= 18.0 {
                    self.side_width_lp2.process_mono_in_place(&mut side_lo, n);
                }
                let need_hp = self.params.width_bass_mono > 0.0
                    || self.bass_mono_cur > 0.0
                    || self.bass_mono_fade_rem > 0;
                if need_hp {
                    side_hi[..n].copy_from_slice(&side_raw[..n]);
                    self.side_width_hp.process_mono_in_place(&mut side_hi, n);
                    if self.params.width_slope >= 18.0 {
                        self.side_width_hp2.process_mono_in_place(&mut side_hi, n);
                    }
                }
                for ((l_slot, r_slot), ((&s_raw, &s_lo), &s_hi)) in left[..n]
                    .iter_mut()
                    .zip(&mut right[..n])
                    .zip(side_raw[..n].iter().zip(&side_lo[..n]).zip(&side_hi[..n]))
                {
                    if self.width_fade_rem > 0 {
                        self.width_cur += self.width_step;
                        self.width_fade_rem -= 1;
                        if self.width_fade_rem == 0 {
                            self.width_cur = self.params.width;
                        }
                    }
                    if self.bass_mono_fade_rem > 0 {
                        self.bass_mono_cur += self.bass_mono_step;
                        self.bass_mono_fade_rem -= 1;
                        if self.bass_mono_fade_rem == 0 {
                            self.bass_mono_cur = self.params.width_bass_mono;
                        }
                    }
                    let w = self.width_cur;
                    let bm = self.bass_mono_cur;
                    let mid = 0.5 * (*l_slot + *r_slot);
                    let high = if need_hp {
                        (s_raw - s_lo) * (1.0 - bm) + s_hi * bm
                    } else {
                        s_raw - s_lo
                    };
                    let side = s_lo * (1.0 - bm) + high * w;
                    *l_slot = mid + side;
                    *r_slot = mid - side;
                }
            } else {
                for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
                    if self.width_fade_rem > 0 {
                        self.width_cur += self.width_step;
                        self.width_fade_rem -= 1;
                        if self.width_fade_rem == 0 {
                            self.width_cur = self.params.width;
                        }
                    }
                    let l = *l_slot;
                    let r = *r_slot;
                    let mid = 0.5 * (l + r);
                    let side = 0.5 * (l - r) * self.width_cur;
                    *l_slot = mid + side;
                    *r_slot = mid - side;
                }
            }
        }
        if self.side_gain != 1.0 || !self.side_gain_smooth.is_settled() {
            if self.side_gain_smooth.is_settled() {
                let side_gain = self.side_gain_smooth.value();
                for (l_slot, r_slot) in left[..n].iter_mut().zip(&mut right[..n]) {
                    let l = *l_slot;
                    let r = *r_slot;
                    let mid = 0.5 * (l + r);
                    let side = 0.5 * (l - r) * side_gain;
                    *l_slot = mid + side;
                    *r_slot = mid - side;
                }
            } else {
                for (l_slot, r_slot) in left[..n].iter_mut().zip(&mut right[..n]) {
                    let l = *l_slot;
                    let r = *r_slot;
                    let mid = 0.5 * (l + r);
                    let side = 0.5 * (l - r) * self.side_gain_smooth.process();
                    *l_slot = mid + side;
                    *r_slot = mid - side;
                }
            }
        }
        if self.params.ms_mid_gain_db != 0.0 {
            let mut mid_buf = [0.0f32; EQ_CHUNK_FRAMES];
            let mut side_buf = [0.0f32; EQ_CHUNK_FRAMES];
            for ((&l, &r), (m, side)) in left[..n]
                .iter()
                .zip(&right[..n])
                .zip(mid_buf[..n].iter_mut().zip(&mut side_buf[..n]))
            {
                *m = 0.5 * (l + r);
                *side = 0.5 * (l - r);
            }
            self.ms_mid.process_mono_in_place(&mut mid_buf, n);
            for ((l, r), (&m, &side)) in left[..n]
                .iter_mut()
                .zip(&mut right[..n])
                .zip(mid_buf[..n].iter().zip(&side_buf[..n]))
            {
                *l = m + side;
                *r = m - side;
            }
        }
        if self.params.mono_below_hz > MONO_BELOW_BYPASS_HZ {
            let mut mid_buf = [0.0f32; EQ_CHUNK_FRAMES];
            let mut side_buf = [0.0f32; EQ_CHUNK_FRAMES];
            for ((&l, &r), (m, side)) in left[..n]
                .iter()
                .zip(&right[..n])
                .zip(mid_buf[..n].iter_mut().zip(&mut side_buf[..n]))
            {
                *m = 0.5 * (l + r);
                *side = 0.5 * (l - r);
            }
            self.side_hp.process_mono_in_place(&mut side_buf, n);
            self.side_hp2.process_mono_in_place(&mut side_buf, n);
            for ((l, r), (&m, &side)) in left[..n]
                .iter_mut()
                .zip(&mut right[..n])
                .zip(mid_buf[..n].iter().zip(&side_buf[..n]))
            {
                *l = m + side;
                *r = m - side;
            }
        }
        let mut out_peak = self.output_peak;
        let mut out_ms = self.output_mean_square;
        if self.out_mat_fade_rem == 0 && self.output_gain_smooth.is_settled() {
            let output_gain = self.output_gain_smooth.value();
            let (channel_l, channel_r) = self.params.output_channel_gains();
            let swap_lr = self.params.swap_lr;
            for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
                let (in_l, in_r) = if swap_lr {
                    (*r_slot, *l_slot)
                } else {
                    (*l_slot, *r_slot)
                };
                let l = finite_or_zero(in_l * output_gain * channel_l)
                    .clamp(-self.ceiling_gain, self.ceiling_gain);
                let r = finite_or_zero(in_r * output_gain * channel_r)
                    .clamp(-self.ceiling_gain, self.ceiling_gain);
                let p = l.abs().max(r.abs());
                if p > out_peak {
                    out_peak = p;
                }
                out_ms += f64::from((l * l).max(r * r));
                *l_slot = l;
                *r_slot = r;
            }
        } else {
            for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
                if self.out_mat_fade_rem > 0 {
                    for k in 0..4 {
                        self.out_mat_cur[k] += self.out_mat_step[k];
                    }
                    self.out_mat_fade_rem -= 1;
                    if self.out_mat_fade_rem == 0 {
                        self.out_mat_cur = self.out_mat_target;
                    }
                }
                let src_l = *l_slot;
                let src_r = *r_slot;
                let m = self.out_mat_cur;
                let og = self.output_gain_smooth.process();
                let l = finite_or_zero((src_l * m[0] + src_r * m[1]) * og)
                    .clamp(-self.ceiling_gain, self.ceiling_gain);
                let r = finite_or_zero((src_l * m[2] + src_r * m[3]) * og)
                    .clamp(-self.ceiling_gain, self.ceiling_gain);
                let p = l.abs().max(r.abs());
                if p > out_peak {
                    out_peak = p;
                }
                out_ms += f64::from((l * l).max(r * r));
                *l_slot = l;
                *r_slot = r;
            }
        }
        self.output_peak = out_peak;
        self.output_mean_square = out_ms;
    }

    /// 原地处理一个单声道块，返回处理的样本数。
    pub fn process_mono(&mut self, samples: &mut [f32]) -> usize {
        let frames = samples.len();
        if self.idle_silent {
            let all_zero = samples.iter().all(|&s| finite_or_zero(s) == 0.0);
            if all_zero {
                samples.fill(0.0);
                self.frames = self.frames.saturating_add(frames as u64);
                return frames;
            }
            self.idle_silent = false;
        }
        let mut start = 0usize;
        while start < frames {
            let n = EQ_CHUNK_FRAMES.min(frames - start);
            let end = start + n;
            let chunk = &mut samples[start..end];
            self.observe_input_mono_block(chunk);
            if !self.params.hpf.is_bypassed() {
                self.hpf_l.process_mono_in_place(chunk, n);
            }
            if self.params.eq_enabled {
                let mut eq_r = [0.0f32; EQ_CHUNK_FRAMES];
                eq_r[..n].copy_from_slice(chunk);
                self.eq
                    .process_in_place(chunk, &mut eq_r[..n], self.params.eq, self.sample_rate);
            }
            self.apply_dyn_eq_mono(chunk, n);
            self.process_mono_post_dyn_eq(chunk);
            start = end;
        }
        if frames > 0 && samples[frames - 1] == 0.0 && self.all_states_zero() {
            self.idle_silent = true;
        }
        frames
    }

    /// 原地处理一个**单声道**块（键模式），返回处理的样本数。
    pub fn process_mono_with_key(&mut self, samples: &mut [f32], key: &[f32]) -> usize {
        self.idle_silent = false;
        let frames = samples.len().min(key.len());
        let mut start = 0usize;
        while start < frames {
            let n = EQ_CHUNK_FRAMES.min(frames - start);
            let end = start + n;
            for s in samples[start..end].iter_mut() {
                let (mono, _) = self.observe_input(*s, *s);
                *s = mono * self.input_gain_smooth.process();
            }
            if !self.params.hpf.is_bypassed() {
                self.hpf_l
                    .process_mono_in_place(&mut samples[start..end], n);
            }
            if self.params.eq_enabled {
                let mut eq_r = [0.0f32; EQ_CHUNK_FRAMES];
                eq_r[..n].copy_from_slice(&samples[start..end]);
                self.eq.process_in_place(
                    &mut samples[start..end],
                    &mut eq_r[..n],
                    self.params.eq,
                    self.sample_rate,
                );
            }
            self.apply_dyn_eq_keyed_mono(&mut samples[start..end], &key[start..end], n);
            for (index, s) in samples[start..end].iter_mut().enumerate() {
                let (out, _) =
                    self.render_frame_with_key(*s, *s, key[start + index], key[start + index]);
                *s = out;
            }
            start = end;
        }
        frames
    }

    /// ① 输入侧：清洗两个样本、记输入计量，返回清洗后的 `(l, r)`。
    #[inline]
    fn observe_input(&mut self, left: f32, right: f32) -> (f32, f32) {
        let l = sanitize_sample(left);
        let r = sanitize_sample(right);
        let peak = l.abs().max(r.abs());
        if peak > self.input_peak {
            self.input_peak = peak;
        }
        self.input_mean_square += f64::from((l * l).max(r * r));
        self.frames = self.frames.saturating_add(1);
        (l, r)
    }

    /// ③④⑤ 一帧（键模式）：滤波 → 动态（检波器读键）→ 输出增益，并记输出计量。
    #[inline]
    fn render_frame_with_key(
        &mut self,
        left: f32,
        right: f32,
        key_left: f32,
        key_right: f32,
    ) -> (f32, f32) {
        let (l, r) = if self.params.filter_enabled {
            if self.params.filter.is_12db() {
                let mut fl = [left];
                let mut fr = [right];
                self.filter_lp12_l.process_mono_in_place(&mut fl, 1);
                self.filter_lp12_r.process_mono_in_place(&mut fr, 1);
                (fl[0], fr[0])
            } else {
                (self.filter_l.process(left), self.filter_r.process(right))
            }
        } else {
            (left, right)
        };

        let (l, r) = if self.params.compressor_enabled {
            let gain = self.compressor.process_gain_with_key(key_left, key_right);
            (l * gain, r * gain)
        } else {
            (l, r)
        };

        let split_identity = self.params.width == 1.0
            && (self.params.width_bass_mono == 0.0 || self.params.width_crossover_hz <= 0.0);
        let (l, r) = if split_identity {
            (l, r)
        } else if self.params.width_crossover_hz > 0.0 {
            let mid = 0.5 * (l + r);
            let s_raw = 0.5 * (l - r);
            let mut s_lo = [s_raw];
            self.side_width_lp.process_mono_in_place(&mut s_lo, 1);
            if self.params.width_slope >= 18.0 {
                self.side_width_lp2.process_mono_in_place(&mut s_lo, 1);
            }
            let high = if self.params.width_bass_mono > 0.0 {
                let mut h = [s_raw];
                self.side_width_hp.process_mono_in_place(&mut h, 1);
                if self.params.width_slope >= 18.0 {
                    self.side_width_hp2.process_mono_in_place(&mut h, 1);
                }
                h[0]
            } else {
                s_raw - s_lo[0]
            };
            let side = s_lo[0] * (1.0 - self.params.width_bass_mono) + high * self.params.width;
            (mid + side, mid - side)
        } else {
            let mid = 0.5 * (l + r);
            let side = 0.5 * (l - r) * self.params.width;
            (mid + side, mid - side)
        };

        let sg = self.side_gain_smooth.process();
        let (l, r) = if sg == 1.0 {
            (l, r)
        } else {
            let mid = 0.5 * (l + r);
            let side = 0.5 * (l - r) * sg;
            (mid + side, mid - side)
        };

        let (l, r) = self.mid_make(l, r);

        let (l, r) = self.mono_make(l, r);

        let (channel_l, channel_r) = self.params.output_channel_gains();
        let (l, r) = if self.params.swap_lr { (r, l) } else { (l, r) };
        let og = self.output_gain_smooth.process();
        let l = finite_or_zero(l * og * channel_l).clamp(-self.ceiling_gain, self.ceiling_gain);
        let r = finite_or_zero(r * og * channel_r).clamp(-self.ceiling_gain, self.ceiling_gain);

        let peak = l.abs().max(r.abs());
        if peak > self.output_peak {
            self.output_peak = peak;
        }
        self.output_mean_square += f64::from((l * l).max(r * r));

        (l, r)
    }

    /// 输入峰值（**线性**满刻度，`1.0` = 0 dBFS），自上次 `reset` 起。
    #[must_use]
    pub const fn input_peak(&self) -> f32 {
        self.input_peak
    }

    /// 输入峰值（dBFS）。静音 ⇒ `f32::NEG_INFINITY`（[`crate::meter::dbfs`] 口径）。
    #[must_use]
    pub fn input_peak_dbfs(&self) -> f32 {
        dbfs(self.input_peak)
    }

    /// 输入 RMS（**线性**，自上次 `reset` 起的联动均方根）。
    #[must_use]
    pub fn input_rms(&self) -> f32 {
        if self.frames == 0 {
            0.0
        } else {
            (self.input_mean_square / self.frames as f64).sqrt() as f32
        }
    }

    /// 输入 RMS（dBFS）。
    #[must_use]
    pub fn input_rms_dbfs(&self) -> f32 {
        dbfs(self.input_rms())
    }

    /// 输出峰值（**线性**），自上次 `reset` 起。这是链**全部五级之后**的读数。
    #[must_use]
    pub const fn output_peak(&self) -> f32 {
        self.output_peak
    }

    /// 输出峰值（dBFS）。
    #[must_use]
    pub fn output_peak_dbfs(&self) -> f32 {
        dbfs(self.output_peak)
    }

    /// 输出 RMS（**线性**，自上次 `reset` 起的联动均方根）。
    #[must_use]
    pub fn output_rms(&self) -> f32 {
        if self.frames == 0 {
            0.0
        } else {
            (self.output_mean_square / self.frames as f64).sqrt() as f32
        }
    }

    /// 输出 RMS（dBFS）。
    #[must_use]
    pub fn output_rms_dbfs(&self) -> f32 {
        dbfs(self.output_rms())
    }

    /// 被压缩过的**帧**数（转自 [`Compressor::reduction_count`]）。
    #[must_use]
    pub const fn gain_reduction_count(&self) -> u64 {
        self.compressor.reduction_count()
    }

    /// 全程最大增益衰减（dB，`≥ 0`，转自 [`Compressor::max_reduction_db`]）。
    #[must_use]
    pub const fn max_gain_reduction_db(&self) -> f32 {
        self.compressor.max_reduction_db()
    }

    /// 平均增益衰减（dB，`≥ 0`，转自 [`Compressor::mean_reduction_db`]）。
    #[must_use]
    pub fn mean_gain_reduction_db(&self) -> Option<f32> {
        self.compressor.mean_reduction_db()
    }

    /// **当前**增益衰减（dB，`≥ 0`，转自 [`Compressor::gain_db`]）。
    #[must_use]
    pub fn current_gain_reduction_db(&self) -> f32 {
        -self.compressor.gain_db()
    }

    /// 动态级当前的输入电平估计（dBFS，转自 [`Compressor::level_db`]）。
    #[must_use]
    pub fn detector_level_db(&self) -> f32 {
        self.compressor.level_db()
    }

    /// 已处理的**帧**数（自上次 `reset`）。
    #[must_use]
    pub const fn processed_frames(&self) -> u64 {
        self.frames
    }
}

impl Default for ChannelStrip {
    fn default() -> Self {
        Self::new(ChannelStripParams::DEFAULT, crate::DEFAULT_SAMPLE_RATE_F32)
    }
}

/// 钳到 `[low, high]`，且**非有限输入一律取 `fallback`**。
/// 增益（dB）的钳制：非有限值归 **`0 dB`**（恒等，`db_to_gain(0) = 1.0`）。
#[inline]
#[must_use]
fn sanitise_gain_db(value: f32) -> f32 {
    clamp_or(value, MIN_GAIN_DB, MAX_GAIN_DB, 0.0)
}

/// EQ 参数的钳制。上下界与 fallback 与 `crates/yeban-dsp/src/shaping.rs` 的
#[inline]
#[must_use]
fn sanitise_eq(params: EqParams) -> EqParams {
    EqParams {
        low_gain: clamp_or(params.low_gain, -24.0, 24.0, 0.0),
        low_freq: clamp_or(params.low_freq, 20.0, 1000.0, 200.0),
        mid_gain: clamp_or(params.mid_gain, -24.0, 24.0, 0.0),
        mid_freq: clamp_or(params.mid_freq, 20.0, 20000.0, 1000.0),
        mid_q: clamp_or(params.mid_q, 0.3, 24.0, 0.9),
        mid2_gain: clamp_or(params.mid2_gain, -24.0, 24.0, 0.0),
        mid2_freq: clamp_or(params.mid2_freq, 20.0, 20000.0, 3000.0),
        mid2_q: clamp_or(params.mid2_q, 0.3, 24.0, 0.9),
        mid3_gain: clamp_or(params.mid3_gain, -24.0, 24.0, 0.0),
        mid3_freq: clamp_or(params.mid3_freq, 20.0, 20000.0, 500.0),
        mid3_q: clamp_or(params.mid3_q, 0.3, 24.0, 1.2),
        mid4_gain: clamp_or(params.mid4_gain, -24.0, 24.0, 0.0),
        mid4_freq: clamp_or(params.mid4_freq, 20.0, 20000.0, 5000.0),
        mid4_q: clamp_or(params.mid4_q, 0.3, 24.0, 1.2),
        high_gain: clamp_or(params.high_gain, -24.0, 24.0, 0.0),
        high_freq: clamp_or(params.high_freq, 1000.0, 20000.0, 4000.0),
        low_ms: params.low_ms.min(2),
        mid_ms: params.mid_ms.min(2),
        mid2_ms: params.mid2_ms.min(2),
        mid3_ms: params.mid3_ms.min(2),
        mid4_ms: params.mid4_ms.min(2),
        high_ms: params.high_ms.min(2),
    }
}

#[cfg(test)]
mod dyn_eq_stereo_and_q_tests {
    use super::{ChannelStrip, ChannelStripParams, DynEqParams};

    #[test]
    fn dyn_eq_stereo_linked_detector_catches_antiphase_resonance() {
        let sr = 48_000.0_f32;
        let params = ChannelStripParams {
            eq_enabled: false,
            filter_enabled: false,
            compressor_enabled: false,
            dyn_eq: DynEqParams {
                freq_hz: 1_000.0,
                threshold_db: -24.0,
                max_cut_db: 12.0,
                q: 2.0,
                ratio: 8.0,
                upward: false,
                ..DynEqParams::DEFAULT
            },
            ..ChannelStripParams::DEFAULT
        };
        let mut strip = ChannelStrip::new(params, sr);
        let n = 4096usize;
        let mut left = vec![0.0_f32; n];
        let mut right = vec![0.0_f32; n];
        for i in 0..n {
            let s = 0.5 * libm::sinf(core::f32::consts::TAU * 1_000.0 * (i as f32) / sr);
            left[i] = s;
            right[i] = -s; // 反相宽声场：旧的单声道求和 0.5*(L+R) 恒为 0
        }
        strip.process_stereo(&mut left, &mut right);
        let tail_peak = left[n / 2..]
            .iter()
            .fold(0.0_f32, |acc, &v| acc.max(v.abs()));
        assert!(
            tail_peak < 0.30,
            "立体声联动动态 EQ 应压制反相 1 kHz 共振峰（实际尾段峰值 {tail_peak:.4}）"
        );
    }

    #[test]
    fn dyn_eq_set_params_updates_q_without_freq_change() {
        let sr = 48_000.0_f32;
        let mut params = ChannelStripParams {
            eq_enabled: false,
            filter_enabled: false,
            compressor_enabled: false,
            dyn_eq: DynEqParams {
                freq_hz: 1_000.0,
                threshold_db: -24.0,
                max_cut_db: 12.0,
                q: 0.5, // 宽带：1.5 kHz 仍在带内
                ratio: 8.0,
                upward: false,
                ..DynEqParams::DEFAULT
            },
            ..ChannelStripParams::DEFAULT
        };
        let mut strip_updated = ChannelStrip::new(params, sr);
        // 仅修改 Q 到极窄 8.0（不改 freq_hz）
        params.dyn_eq.q = 8.0;
        strip_updated.set_params(params);
        let mut strip_fresh = ChannelStrip::new(params, sr);

        let n = 4096usize;
        let mut l1 = vec![0.0_f32; n];
        let mut r1 = vec![0.0_f32; n];
        for i in 0..n {
            let s = 0.5 * libm::sinf(core::f32::consts::TAU * 1_500.0 * (i as f32) / sr);
            l1[i] = s;
            r1[i] = s;
        }
        let mut l2 = l1.clone();
        let mut r2 = r1.clone();
        strip_updated.process_stereo(&mut l1, &mut r1);
        strip_fresh.process_stereo(&mut l2, &mut r2);
        let max_diff = l1
            .iter()
            .zip(l2.iter())
            .fold(0.0_f32, |acc, (&a, &b)| acc.max((a - b).abs()));
        assert!(
            max_diff < 1e-6,
            "仅通过 set_params 修改 dyn_eq.q 后应与新构造实例一致（最大差 {max_diff:.6}）"
        );
    }

    #[test]
    fn eq_per_band_ms_and_upward_dyn_eq_work_independently() {
        let sr = 48_000.0_f32;
        let mut params = ChannelStripParams {
            filter_enabled: false,
            compressor_enabled: false,
            ..ChannelStripParams::DEFAULT
        };
        params.eq.high_gain = 12.0;
        params.eq.high_freq = 2000.0;
        params.eq.high_ms = 2;
        params.eq.mid3_gain = -12.0;
        params.eq.mid3_freq = 800.0;
        params.eq.mid3_q = 4.0;
        params.eq.mid3_ms = 1;

        let n = 1024;
        let sine_hi: Vec<f32> = (0..n)
            .map(|i| 0.3 * libm::sinf(2.0 * core::f32::consts::PI * 6000.0 * i as f32 / sr))
            .collect();
        let mut l_mid = sine_hi.clone();
        let mut r_mid = sine_hi.clone();
        let mut strip_m = ChannelStrip::new(params, sr);
        strip_m.process_stereo(&mut l_mid, &mut r_mid);

        let mut l_side = sine_hi.clone();
        let mut r_side: Vec<f32> = sine_hi.iter().map(|&x| -x).collect();
        let mut strip_s = ChannelStrip::new(params, sr);
        strip_s.process_stereo(&mut l_side, &mut r_side);

        let rms_in: f32 = (sine_hi[256..].iter().map(|x| x * x).sum::<f32>() / 768.0).sqrt();
        let rms_mid: f32 = (l_mid[256..].iter().map(|x| x * x).sum::<f32>() / 768.0).sqrt();
        let rms_side: f32 = (l_side[256..].iter().map(|x| x * x).sum::<f32>() / 768.0).sqrt();
        assert!(
            (rms_mid - rms_in).abs() < 0.02,
            "Side-only EQ 不应显著改变纯 Mid 信号"
        );
        assert!(
            rms_side > rms_in * 2.0,
            "Side-only +12dB High Shelf 必须显著提升纯 Side 高频"
        );

        let mut up_params = ChannelStripParams {
            eq_enabled: false,
            filter_enabled: false,
            compressor_enabled: false,
            ..ChannelStripParams::DEFAULT
        };
        up_params.dyn_eq = DynEqParams {
            freq_hz: 2000.0,
            threshold_db: -24.0,
            max_cut_db: 9.0,
            q: 1.5,
            ratio: 4.0,
            upward: true,
            ..DynEqParams::DEFAULT
        };
        let tone: Vec<f32> = (0..2048)
            .map(|i| 0.4 * libm::sinf(2.0 * core::f32::consts::PI * 2000.0 * i as f32 / sr))
            .collect();
        let mut l_up = tone.clone();
        let mut r_up = tone.clone();
        let mut strip_up = ChannelStrip::new(up_params, sr);
        strip_up.process_stereo(&mut l_up, &mut r_up);
        let rms_dry = (tone[1024..].iter().map(|x| x * x).sum::<f32>() / 1024.0).sqrt();
        let rms_up = (l_up[1024..].iter().map(|x| x * x).sum::<f32>() / 1024.0).sqrt();
        assert!(
            rms_up > rms_dry * 1.4,
            "Upward DynEQ 必须对超阈目标频段做正向提升: dry={rms_dry}, up={rms_up}"
        );
    }

    #[test]
    fn req13_width_crossover_12_and_24db_matches_butterworth_response() {
        let sr = 48_000.0_f32;
        let fc = 500.0_f32;
        let width = 1.6_f32;
        let test_freqs = [30.0_f32, 80.0, 200.0, 500.0, 1200.0, 4000.0, 12_000.0];

        // 12 dB/oct: single 2nd-order Butterworth LP; 24 dB/oct: two cascaded 2nd-order Butterworth LPs.
        for &(slope, stages) in &[(12.0_f32, 1usize), (24.0_f32, 2usize)] {
            let mut params = ChannelStripParams {
                eq_enabled: false,
                filter_enabled: false,
                compressor_enabled: false,
                width,
                width_crossover_hz: fc,
                width_slope: slope,
                ..ChannelStripParams::DEFAULT
            };
            params.hpf.freq_hz = 0.0;
            let mut bq_ref = super::Biquad::identity();
            bq_ref.lowpass(sr, fc, super::HpfParams::Q);

            for &f in &test_freqs {
                let n = 16_384usize;
                let mut l = vec![0.0_f32; n];
                let mut r = vec![0.0_f32; n];
                let mut ref_side_in = vec![0.0_f32; n];
                for i in 0..n {
                    let s = 0.5 * libm::sinf(2.0 * core::f32::consts::PI * f * i as f32 / sr);
                    l[i] = s;
                    r[i] = -s;
                    ref_side_in[i] = s;
                }
                let mut strip = ChannelStrip::new(params, sr);
                strip.process_stereo(&mut l, &mut r);

                let mut ref_lo = ref_side_in.clone();
                for _ in 0..stages {
                    let mut stage_bq = bq_ref;
                    stage_bq.process_mono_in_place(&mut ref_lo, n);
                }

                let start = n / 2;
                let mut e_out = 0.0_f64;
                let mut e_ref = 0.0_f64;
                for i in start..n {
                    let s_out = 0.5 * f64::from(l[i] - r[i]);
                    let s_ref = f64::from(ref_lo[i])
                        + f64::from(ref_side_in[i] - ref_lo[i]) * f64::from(width);
                    e_out += s_out * s_out;
                    e_ref += s_ref * s_ref;
                }
                let diff_db = (10.0 * libm::log10(e_out / e_ref)).abs();
                assert!(
                    diff_db < 0.1,
                    "slope={slope} f={f}Hz side 增益误差超限: {diff_db:.4} dB"
                );
            }
        }

        // width=1.0 必须精确旁通（逐采样一致）
        let bypass_params = ChannelStripParams {
            eq_enabled: false,
            filter_enabled: false,
            compressor_enabled: false,
            width: 1.0,
            width_crossover_hz: fc,
            width_slope: 24.0,
            ..ChannelStripParams::DEFAULT
        };
        let mut l = vec![0.25_f32; 256];
        let mut r = vec![-0.15_f32; 256];
        let orig_l = l.clone();
        let orig_r = r.clone();
        let mut strip = ChannelStrip::new(bypass_params, sr);
        strip.process_stereo(&mut l, &mut r);
        assert_eq!(l, orig_l);
        assert_eq!(r, orig_r);
    }

    #[test]
    fn req13_pink_noise_broadband_width_crossover_matches_reference_within_0_1db() {
        let sr = 48_000.0_f32;
        let fc = 400.0_f32;
        let width = 1.5_f32;
        let n = 32_768usize;

        // 确定性 Paul Kellet 粉噪（立体声非相关左右声道）
        let mut seed = 0x1234_5678_9abc_def0_u64;
        let mut next_white = || -> f32 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let bits = (seed >> 40) as u32;
            (bits as f32 / ((1u32 << 24) as f32)) * 2.0 - 1.0
        };
        let mut gen_pink = || -> Vec<f32> {
            let (mut b0, mut b1, mut b2, mut b3, mut b4, mut b5, mut b6) =
                (0.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                let w = next_white();
                b0 = 0.99886 * b0 + w * 0.0555179;
                b1 = 0.99332 * b1 + w * 0.0750759;
                b2 = 0.96900 * b2 + w * 0.153_852;
                b3 = 0.86650 * b3 + w * 0.3104856;
                b4 = 0.55000 * b4 + w * 0.5329522;
                b5 = -0.7616 * b5 - w * 0.0168980;
                let pink = (b0 + b1 + b2 + b3 + b4 + b5 + b6 + w * 0.5362) * 0.05;
                b6 = w * 0.115926;
                out.push(pink);
            }
            out
        };
        let in_l = gen_pink();
        let in_r = gen_pink();
        let side_in: Vec<f32> = in_l
            .iter()
            .zip(&in_r)
            .map(|(&l, &r)| 0.5 * (l - r))
            .collect();

        for &(slope, stages) in &[(12.0_f32, 1usize), (24.0_f32, 2usize)] {
            let mut l = in_l.clone();
            let mut r = in_r.clone();
            let params = ChannelStripParams {
                eq_enabled: false,
                filter_enabled: false,
                compressor_enabled: false,
                width,
                width_crossover_hz: fc,
                width_slope: slope,
                ..ChannelStripParams::DEFAULT
            };
            let mut strip = ChannelStrip::new(params, sr);
            strip.process_stereo(&mut l, &mut r);

            let mut ref_lo = side_in.clone();
            let mut bq_ref = super::Biquad::identity();
            bq_ref.lowpass(sr, fc, super::HpfParams::Q);
            for _ in 0..stages {
                let mut stage_bq = bq_ref;
                stage_bq.process_mono_in_place(&mut ref_lo, n);
            }

            let mut e_out = 0.0_f64;
            let mut e_ref = 0.0_f64;
            let mut e_err = 0.0_f64;
            for i in 4096..n {
                let s_out = 0.5 * f64::from(l[i] - r[i]);
                let s_ref =
                    f64::from(ref_lo[i]) + f64::from(side_in[i] - ref_lo[i]) * f64::from(width);
                e_out += s_out * s_out;
                e_ref += s_ref * s_ref;
                let d = s_out - s_ref;
                e_err += d * d;
            }
            let diff_db = (10.0 * libm::log10(e_out / e_ref)).abs();
            assert!(diff_db < 0.01, "pink noise slope={slope} diff_db={diff_db}");
            assert!(
                e_err / e_ref < 1.0e-10,
                "pink noise slope={slope} residual={e_err}"
            );
        }
    }

    #[test]
    fn width_bass_mono_collapses_low_side_and_widens_high_side() {
        let sr = 48_000.0_f32;
        let n = 4096usize;
        let render_side = |freq: f32| -> f32 {
            let side: Vec<f32> = (0..n)
                .map(|i| 0.5 * libm::sinf(2.0 * core::f32::consts::PI * freq * i as f32 / sr))
                .collect();
            let mut l = side.clone();
            let mut r: Vec<f32> = side.iter().map(|v| -v).collect();
            let params = ChannelStripParams {
                eq_enabled: false,
                filter_enabled: false,
                compressor_enabled: false,
                width: 2.0,
                width_crossover_hz: 500.0,
                width_bass_mono: 1.0,
                ..ChannelStripParams::DEFAULT
            };
            ChannelStrip::new(params, sr).process_stereo(&mut l, &mut r);
            let side_out: Vec<f32> = l.iter().zip(&r).map(|(&a, &b)| 0.5 * (a - b)).collect();
            (side_out[2048..].iter().map(|v| v * v).sum::<f32>() / 2048.0).sqrt()
        };
        let input_rms = 0.5 / 2.0_f32.sqrt();
        let low = render_side(80.0) / input_rms;
        let high = render_side(4000.0) / input_rms;
        assert!(
            low < 0.08,
            "80 Hz side 应被 bass-mono 压掉: low={low} high={high}"
        );
        assert!(high > 1.5, "4 kHz side 应按 width=2 展宽: {high}");
        let clamped = ChannelStripParams {
            width_bass_mono: 4.0,
            ..ChannelStripParams::DEFAULT
        }
        .sanitised();
        assert_eq!(clamped.width_bass_mono, 1.0);
    }

    #[test]
    fn mono_maker_fourth_order_has_steeper_side_slope() {
        let sr = 48_000.0_f32;
        let n = 4096usize;
        let run = |freq: f32| -> f32 {
            let side: Vec<f32> = (0..n)
                .map(|i| 0.5 * libm::sinf(2.0 * core::f32::consts::PI * freq * i as f32 / sr))
                .collect();
            let mut l = side.clone();
            let mut r: Vec<f32> = side.iter().map(|v| -v).collect();
            let params = ChannelStripParams {
                filter_enabled: false,
                compressor_enabled: false,
                mono_below_hz: 1000.0,
                ..ChannelStripParams::DEFAULT
            };
            ChannelStrip::new(params, sr).process_stereo(&mut l, &mut r);
            let side_out: Vec<f32> = l.iter().zip(&r).map(|(&a, &b)| 0.5 * (a - b)).collect();
            let rms = (side_out[2048..].iter().map(|v| v * v).sum::<f32>() / 2048.0).sqrt();
            rms / (0.5 / 2.0_f32.sqrt())
        };
        let at_cutoff = run(1000.0);
        let below = run(500.0);
        assert!(
            (at_cutoff - 0.707).abs() < 0.08,
            "1 kHz 应约 -3 dB，实际 {at_cutoff}"
        );
        assert!(below < 0.2, "半频 500 Hz 四阶应深度衰减，实际 {below}");
    }

    #[test]
    fn negative_width_inverts_side_and_swaps_channels() {
        let sr = 48_000.0_f32;
        let mut l = vec![0.6_f32; 256];
        let mut r = vec![-0.2_f32; 256];
        let params = ChannelStripParams {
            filter_enabled: false,
            compressor_enabled: false,
            width: -1.0,
            ..ChannelStripParams::DEFAULT
        };
        ChannelStrip::new(params, sr).process_stereo(&mut l, &mut r);
        for i in 64..256 {
            assert!((l[i] + 0.2).abs() < 1e-5, "width=-1 应交换左右声道: {i}");
            assert!((r[i] - 0.6).abs() < 1e-5, "width=-1 应交换左右声道: {i}");
        }
        let clamped = ChannelStripParams {
            width: -9.0,
            ..ChannelStripParams::DEFAULT
        }
        .sanitised();
        assert_eq!(clamped.width, -2.0);
    }

    #[test]
    fn ms_side_gain_scales_only_side_and_sanitises_bounds() {
        let sr = 48_000.0_f32;
        let n = 512usize;
        let l0: Vec<f32> = (0..n)
            .map(|i| 0.4 * libm::sinf(2.0 * core::f32::consts::PI * 1000.0 * i as f32 / sr))
            .collect();
        let r0: Vec<f32> = (0..n)
            .map(|i| 0.2 * libm::sinf(2.0 * core::f32::consts::PI * 700.0 * i as f32 / sr))
            .collect();
        let base_params = ChannelStripParams {
            filter_enabled: false,
            compressor_enabled: false,
            ..ChannelStripParams::DEFAULT
        };
        let mut l_base = l0.clone();
        let mut r_base = r0.clone();
        ChannelStrip::new(base_params, sr).process_stereo(&mut l_base, &mut r_base);

        let gain_db = 6.020_6_f32;
        let gained_params = ChannelStripParams {
            ms_side_gain_db: gain_db,
            ..base_params
        };
        let mut l_gain = l0;
        let mut r_gain = r0;
        ChannelStrip::new(gained_params, sr).process_stereo(&mut l_gain, &mut r_gain);

        let g = 10.0_f32.powf(gain_db / 20.0);
        for i in 0..n {
            let mid_base = 0.5 * (l_base[i] + r_base[i]);
            let side_base = 0.5 * (l_base[i] - r_base[i]);
            let mid_gain = 0.5 * (l_gain[i] + r_gain[i]);
            let side_gain = 0.5 * (l_gain[i] - r_gain[i]);
            assert!(
                (mid_gain - mid_base).abs() < 1e-5,
                "mid must stay unchanged at {i}"
            );
            assert!(
                (side_gain - side_base * g).abs() < 1e-5,
                "side must scale by dB gain at {i}"
            );
        }

        let clamped = ChannelStripParams {
            ms_side_gain_db: 99.0,
            ..ChannelStripParams::DEFAULT
        }
        .sanitised();
        assert_eq!(clamped.ms_side_gain_db, 18.0);
        let nan = ChannelStripParams {
            ms_side_gain_db: f32::NAN,
            ..ChannelStripParams::DEFAULT
        }
        .sanitised();
        assert_eq!(nan.ms_side_gain_db, 0.0);
    }
    #[test]
    fn balance_swap_and_polarity_are_applied_to_stereo_output() {
        let sr = 48_000.0;
        let base = ChannelStripParams {
            eq_enabled: false,
            filter_enabled: false,
            compressor_enabled: false,
            ..ChannelStripParams::DEFAULT
        };
        let run = |params: ChannelStripParams, l_in: f32, r_in: f32| -> (f32, f32) {
            let mut strip = ChannelStrip::new(params, sr);
            let mut l = [l_in];
            let mut r = [r_in];
            strip.process_stereo(&mut l, &mut r);
            (l[0], r[0])
        };
        let (l, r) = run(
            ChannelStripParams {
                balance: 1.0,
                ..base
            },
            0.5,
            0.25,
        );
        assert!(
            l.abs() < 1e-6 && (r - 0.25).abs() < 1e-6,
            "balance +1: {l},{r}"
        );
        let (l, r) = run(
            ChannelStripParams {
                balance: -1.0,
                ..base
            },
            0.5,
            0.25,
        );
        assert!(
            (l - 0.5).abs() < 1e-6 && r.abs() < 1e-6,
            "balance -1: {l},{r}"
        );
        let (l, r) = run(
            ChannelStripParams {
                balance: 0.5,
                ..base
            },
            0.8,
            0.4,
        );
        assert!(
            (l - 0.4).abs() < 1e-6 && (r - 0.4).abs() < 1e-6,
            "balance +0.5: {l},{r}"
        );
        let (l, r) = run(
            ChannelStripParams {
                swap_lr: true,
                ..base
            },
            0.5,
            0.25,
        );
        assert!(
            (l - 0.25).abs() < 1e-6 && (r - 0.5).abs() < 1e-6,
            "swap: {l},{r}"
        );
        let (l, r) = run(
            ChannelStripParams {
                invert_right: true,
                ..base
            },
            0.5,
            0.25,
        );
        assert!(
            (l - 0.5).abs() < 1e-6 && (r + 0.25).abs() < 1e-6,
            "invert right: {l},{r}"
        );
        let (l, r) = run(
            ChannelStripParams {
                invert_left: true,
                ..base
            },
            0.5,
            0.25,
        );
        assert!(
            (l + 0.5).abs() < 1e-6 && (r - 0.25).abs() < 1e-6,
            "invert left: {l},{r}"
        );
    }
    #[test]
    fn strip_ceiling_bounds_double_trim_and_width_gain() {
        let params = ChannelStripParams {
            input_gain_db: 36.0,
            output_gain_db: 36.0,
            ceiling_db: -6.0,
            width: 2.0,
            eq_enabled: false,
            filter_enabled: false,
            compressor_enabled: false,
            ..ChannelStripParams::DEFAULT
        };
        let ceiling = 10f32.powf(-6.0 / 20.0);
        let mut strip = ChannelStrip::new(params, 48_000.0);
        let mut left = vec![0.5f32; 256];
        let mut right = vec![0.25f32; 256];
        strip.process_stereo(&mut left, &mut right);
        let peak = left
            .iter()
            .chain(right.iter())
            .fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak <= ceiling + 1e-5, "peak={peak} ceiling={ceiling}");
        assert!(peak > 0.1, "expected signal to remain audible");
        let mut mono_strip = ChannelStrip::new(params, 48_000.0);
        let mut mono = vec![0.5f32; 256];
        mono_strip.process_mono(&mut mono);
        let mono_peak = mono.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(
            mono_peak <= ceiling + 1e-5,
            "mono peak={mono_peak} ceiling={ceiling}"
        );
    }
    #[test]
    fn eq_bands_accept_full_20khz_audio_range() {
        let params = ChannelStripParams {
            eq: crate::shaping::EqParams {
                mid_freq: 20_000.0,
                mid2_freq: 19_000.0,
                mid3_freq: 18_000.0,
                mid4_freq: 17_000.0,
                high_freq: 20_000.0,
                ..ChannelStripParams::DEFAULT.eq
            },
            ..ChannelStripParams::DEFAULT
        }
        .sanitised();
        assert_eq!(params.eq.mid_freq, 20_000.0);
        assert_eq!(params.eq.mid2_freq, 19_000.0);
        assert_eq!(params.eq.mid3_freq, 18_000.0);
        assert_eq!(params.eq.mid4_freq, 17_000.0);
        assert_eq!(params.eq.high_freq, 20_000.0);
    }

    #[test]
    fn live_mode_and_utility_switches_are_click_free() {
        use super::FilterParams;
        let sr = 48_000.0_f32;
        let frames = 4_800usize;
        let mut l = vec![0.0f32; frames];
        let mut r = vec![0.0f32; frames];
        for i in 0..frames {
            let t = i as f32 / sr;
            l[i] = 0.4 * libm::sinf(core::f32::consts::TAU * 220.0 * t);
            r[i] = 0.25 * libm::sinf(core::f32::consts::TAU * 330.0 * t);
        }
        let mut p = ChannelStripParams {
            eq_enabled: false,
            compressor_enabled: false,
            filter_enabled: true,
            filter: FilterParams {
                cutoff_hz: 1_800.0,
                resonance: 0.2,
                drive: 0.1,
                slope_db_oct: FilterParams::SLOPE_24,
            },
            ..ChannelStripParams::DEFAULT
        };
        let mut strip = ChannelStrip::new(p, sr);
        let mut pos = 0usize;
        let mut max_d2_after_warmup = 0.0f32;
        while pos < frames {
            let n = 128.min(frames - pos);
            if pos == 1_024 {
                p.filter.slope_db_oct = FilterParams::SLOPE_12;
                strip.set_params(p);
            } else if pos == 2_048 {
                p.width = 1.6;
                p.width_crossover_hz = 250.0;
                p.width_bass_mono = 1.0;
                strip.set_params(p);
            } else if pos == 3_072 {
                p.invert_left = true;
                strip.set_params(p);
            } else if pos == 3_840 {
                p.swap_lr = true;
                strip.set_params(p);
            }
            strip.process_stereo(&mut l[pos..pos + n], &mut r[pos..pos + n]);
            pos += n;
        }
        for i in 512..frames {
            let d2l = (l[i] - 2.0 * l[i - 1] + l[i - 2]).abs();
            let d2r = (r[i] - 2.0 * r[i - 1] + r[i - 2]).abs();
            max_d2_after_warmup = max_d2_after_warmup.max(d2l).max(d2r);
        }
        assert!(
            max_d2_after_warmup < 0.01,
            "expected click-free live transitions, got max_d2={max_d2_after_warmup}"
        );
    }

    #[test]
    fn live_gain_changes_smooth_without_step_click() {
        let sr = 48_000.0;
        let mut params = ChannelStripParams::DEFAULT;
        params.eq_enabled = false;
        params.filter_enabled = false;
        params.compressor_enabled = false;
        let mut strip = ChannelStrip::new(params, sr);
        let mut l = vec![0.25f32; 512];
        let mut r = vec![0.25f32; 512];
        strip.process_stereo(&mut l, &mut r);

        // 实时跳变输出增益 (+12 dB -> ~4.0x)
        strip.set_output_gain(4.0);
        let mut l2 = vec![0.25f32; 2048];
        let mut r2 = vec![0.25f32; 2048];
        strip.process_stereo(&mut l2, &mut r2);

        // 首样本不得直接跳到 1.0，须由 τ≈5 ms 平滑过渡
        assert!(l2[0] < 0.35, "first sample jumped too sharply: {}", l2[0]);
        assert!(
            (l2[2047] - 1.0).abs() < 1e-3,
            "did not converge to target: {}",
            l2[2047]
        );
        let max_step = l2
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_step < 0.01,
            "excessive per-sample gain jump: {max_step}"
        );
    }
}
