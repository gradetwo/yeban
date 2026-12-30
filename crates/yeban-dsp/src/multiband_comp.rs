//! **三段 Linkwitz-Riley 相位一致多段压缩器（Multiband Compressor）** [ARCH-DSP-001, ARCH-RT-001, ARCH-DET-001]。
//!
//! - 采用 4 阶 Linkwitz-Riley（LR4 = 两级 2 阶 Butterworth 级联）三分频网络，含全通相位对齐补偿：
//!   当三段压缩比均为 1:1 且增益为 0 dB 时，三段求和幅频响应平坦（0 dB 误差）。
//! - 低/中/高三段各自独立阈值、压缩比与补偿增益，支持并行干湿比（`mix`）与单段独奏（`solo_band`）。
//! - 纯 `libm` 数学、零堆分配、实时安全。

use crate::math::flush_denormal;
use crate::smoothing::ParamSmoother;

/// 多段压缩参数的定义域与缺省（**唯一事实源**，T-FIX-2019995）。
///
/// MCP 契约（`yeban-mcp` 的 `effect_params.rs`）经
/// `yeban_model::effect_defaults` 转发本表，不再各自维护字面量；
/// `sanitised` 的钳制域与 `DEFAULT` 的缺省也取自本表。
pub mod spec {
    /// 低/中分频点（Hz）。
    pub const LOW_XOVER_HZ: (f32, f32) = (40.0, 1000.0);
    /// 低/中分频点缺省（Hz）。
    pub const LOW_XOVER_HZ_DEFAULT: f32 = 220.0;
    /// 中/高分频点（Hz）。
    pub const HIGH_XOVER_HZ: (f32, f32) = (800.0, 12_000.0);
    /// 中/高分频点缺省（Hz）。
    pub const HIGH_XOVER_HZ_DEFAULT: f32 = 2800.0;
    /// 每段阈值（dBFS）。
    pub const THRESHOLD_DB: (f32, f32) = (-60.0, 0.0);
    /// 每段阈值缺省（dBFS）。
    pub const THRESHOLD_DB_DEFAULT: f32 = -18.0;
    /// 每段压缩比（`:1`）。
    pub const RATIO: (f32, f32) = (1.0, 20.0);
    /// 每段压缩比缺省（`:1`，1.0 = 不压，透明直通）。
    pub const RATIO_DEFAULT: f32 = 1.0;
    /// 每段补偿增益（dB）。
    pub const MAKEUP_DB: (f32, f32) = (-12.0, 12.0);
    /// 每段补偿增益缺省（dB）。
    pub const MAKEUP_DB_DEFAULT: f32 = 0.0;
    /// 共享起音时间（ms）。
    pub const ATTACK_MS: (f32, f32) = (0.5, 200.0);
    /// 起音时间缺省（ms）。
    pub const ATTACK_MS_DEFAULT: f32 = 10.0;
    /// 共享释放时间（ms）。
    pub const RELEASE_MS: (f32, f32) = (10.0, 1000.0);
    /// 释放时间缺省（ms）。
    pub const RELEASE_MS_DEFAULT: f32 = 120.0;
    /// 并行混合比。
    pub const MIX: (f32, f32) = (0.0, 1.0);
    /// 混合比缺省（全湿）。
    pub const MIX_DEFAULT: f32 = 1.0;
    /// 独奏频段（0=全部 1=低 2=中 3=高）。
    pub const SOLO_BAND: (f32, f32) = (0.0, 3.0);
    /// 独奏频段缺省（全部）。
    pub const SOLO_BAND_DEFAULT: f32 = 0.0;
    /// 外部侧链仅触发低频段开关（0/1）。
    pub const SC_LOW_ONLY: (f32, f32) = (0.0, 1.0);
    /// 仅低频段开关缺省（开）。
    pub const SC_LOW_ONLY_DEFAULT: f32 = 1.0;
    /// 外部侧链分频段位掩码（0=跟随仅低频开关）。
    pub const SC_BAND_MASK: (f32, f32) = (0.0, 7.0);
    /// 位掩码缺省（跟随开关）。
    pub const SC_BAND_MASK_DEFAULT: f32 = 0.0;
    /// 外部侧链检波带通下限（Hz，取下界 = 不高通）。
    pub const SC_BAND_LO_HZ: (f32, f32) = (20.0, 20_000.0);
    /// 带通下限缺省（Hz）。
    pub const SC_BAND_LO_HZ_DEFAULT: f32 = 20.0;
    /// 外部侧链检波带通上限（Hz，取上界 = 不低通）。
    pub const SC_BAND_HI_HZ: (f32, f32) = (20.0, 20_000.0);
    /// 带通上限缺省（Hz）。
    pub const SC_BAND_HI_HZ_DEFAULT: f32 = 20_000.0;
    /// 外部侧链固定最大闪避深度（dB，0 = 传统阈值压缩）。
    pub const SC_DUCK_DB: (f32, f32) = (0.0, 36.0);
    /// 闪避深度缺省（dB）。
    pub const SC_DUCK_DB_DEFAULT: f32 = 0.0;
}

/// 三段多段压缩器参数（`Copy`，离线与实时共享）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MultibandCompParams {
    /// 低/中分频点（Hz，40..=1000，默认 220）。
    pub low_crossover_hz: f32,
    /// 中/高分频点（Hz，800..=12000，默认 2800）。
    pub high_crossover_hz: f32,
    /// 低频段阈值（dBFS，-60..=0，默认 -18）。
    pub low_threshold_db: f32,
    /// 低频段压缩比（1.0..=20.0，默认 1.0 = 不压）。
    pub low_ratio: f32,
    /// 低频段补偿增益（dB，-12..=12，默认 0）。
    pub low_gain_db: f32,
    /// 中频段阈值（dBFS，-60..=0，默认 -18）。
    pub mid_threshold_db: f32,
    /// 中频段压缩比（1.0..=20.0，默认 1.0 = 不压）。
    pub mid_ratio: f32,
    /// 中频段补偿增益（dB，-12..=12，默认 0）。
    pub mid_gain_db: f32,
    /// 高频段阈值（dBFS，-60..=0，默认 -18）。
    pub high_threshold_db: f32,
    /// 高频段压缩比（1.0..=20.0，默认 1.0 = 不压）。
    pub high_ratio: f32,
    /// 高频段补偿增益（dB，-12..=12，默认 0）。
    pub high_gain_db: f32,
    /// 共享起音时间（ms，0.5..=200，默认 10）。
    pub attack_ms: f32,
    /// 共享释音时间（ms，10..=1000，默认 120）。
    pub release_ms: f32,
    /// 干湿混合比（0..=1，默认 1.0；`0` = 旁通）。
    pub mix: f32,
    /// 独奏频段：`0` = 全部，`1` = 仅低频，`2` = 仅中频，`3` = 仅高频。
    pub solo_band: u8,
    /// 外部侧链仅触发低频段开关：`true` = 仅低频段受外部侧链键控（经典底鼓→贝斯），`false` = 三段均由外部侧链触发。
    /// 当 `sidechain_band_mask` 显式设为非 0 位掩码时，以 `sidechain_band_mask` 为准。
    pub sidechain_low_only: bool,
    /// 外部侧链分频段位掩码（`0` = 跟随 `sidechain_low_only`；bit0=低频 `1`，bit1=中频 `2`，bit2=高频 `4`，`7`=全三段）。
    pub sidechain_band_mask: u8,
    /// REQ-06: 外部侧链检波带通低切频率（Hz，20..=20000，默认 20 = 不高通）。
    pub sidechain_band_lo_hz: f32,
    /// REQ-06: 外部侧链检波带通高切频率（Hz，20..=20000，默认 20000 = 不低通）。
    pub sidechain_band_hi_hz: f32,
    /// REQ-06: 外部侧链固定深度闪避量（dB，0..=36，默认 0 = 走标准压缩比；>0 时按侧链包络平滑压低至最多 `-sidechain_duck_db`）。
    pub sidechain_duck_db: f32,
}

impl MultibandCompParams {
    /// 默认参数（三段均 1:1 / 0 dB，透明直通；数值取自 [`spec`]）。
    pub const DEFAULT: Self = Self {
        low_crossover_hz: spec::LOW_XOVER_HZ_DEFAULT,
        high_crossover_hz: spec::HIGH_XOVER_HZ_DEFAULT,
        low_threshold_db: spec::THRESHOLD_DB_DEFAULT,
        low_ratio: spec::RATIO_DEFAULT,
        low_gain_db: spec::MAKEUP_DB_DEFAULT,
        mid_threshold_db: spec::THRESHOLD_DB_DEFAULT,
        mid_ratio: spec::RATIO_DEFAULT,
        mid_gain_db: spec::MAKEUP_DB_DEFAULT,
        high_threshold_db: spec::THRESHOLD_DB_DEFAULT,
        high_ratio: spec::RATIO_DEFAULT,
        high_gain_db: spec::MAKEUP_DB_DEFAULT,
        attack_ms: spec::ATTACK_MS_DEFAULT,
        release_ms: spec::RELEASE_MS_DEFAULT,
        mix: spec::MIX_DEFAULT,
        solo_band: 0,
        sidechain_low_only: true,
        sidechain_band_mask: 0,
        sidechain_band_lo_hz: spec::SC_BAND_LO_HZ_DEFAULT,
        sidechain_band_hi_hz: spec::SC_BAND_HI_HZ_DEFAULT,
        sidechain_duck_db: spec::SC_DUCK_DB_DEFAULT,
    };

    /// 一键插入种子（T-FIX-2019995）：契约缺省与 DSP 缺省统一到透明直通后，
    /// 新插入的多段压缩按本组可听值播种（等于统一前的契约缺省：
    /// 分频 200/2500 Hz、三段比 2.5/3/2.5），「插上即听见」的第一声不变。
    /// 既有工程与 MCP 显式参数不走这里。
    pub const INSERT_SEED: Self = Self {
        low_crossover_hz: 200.0,
        high_crossover_hz: 2500.0,
        low_ratio: 2.5,
        mid_ratio: 3.0,
        high_ratio: 2.5,
        ..Self::DEFAULT
    };

    /// 返回最终生效的外部侧链频段位掩码（bit0=低，bit1=中，bit2=高）。
    #[must_use]
    pub const fn effective_sidechain_band_mask(self) -> u8 {
        let masked = self.sidechain_band_mask & 0b111;
        if masked != 0 {
            masked
        } else if self.sidechain_low_only {
            0b001
        } else {
            0b111
        }
    }

    /// 钳制到合法范围并保证 `high_crossover_hz >= low_crossover_hz * 1.5`。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let low_x = clamp_finite(
            self.low_crossover_hz,
            spec::LOW_XOVER_HZ.0,
            spec::LOW_XOVER_HZ.1,
            spec::LOW_XOVER_HZ_DEFAULT,
        );
        let high_x = clamp_finite(
            self.high_crossover_hz,
            (low_x * 1.5).max(spec::HIGH_XOVER_HZ.0),
            spec::HIGH_XOVER_HZ.1,
            spec::HIGH_XOVER_HZ_DEFAULT,
        );
        Self {
            low_crossover_hz: low_x,
            high_crossover_hz: high_x,
            low_threshold_db: clamp_finite(
                self.low_threshold_db,
                spec::THRESHOLD_DB.0,
                spec::THRESHOLD_DB.1,
                spec::THRESHOLD_DB_DEFAULT,
            ),
            low_ratio: clamp_finite(
                self.low_ratio,
                spec::RATIO.0,
                spec::RATIO.1,
                spec::RATIO_DEFAULT,
            ),
            low_gain_db: clamp_finite(
                self.low_gain_db,
                spec::MAKEUP_DB.0,
                spec::MAKEUP_DB.1,
                spec::MAKEUP_DB_DEFAULT,
            ),
            mid_threshold_db: clamp_finite(
                self.mid_threshold_db,
                spec::THRESHOLD_DB.0,
                spec::THRESHOLD_DB.1,
                spec::THRESHOLD_DB_DEFAULT,
            ),
            mid_ratio: clamp_finite(
                self.mid_ratio,
                spec::RATIO.0,
                spec::RATIO.1,
                spec::RATIO_DEFAULT,
            ),
            mid_gain_db: clamp_finite(
                self.mid_gain_db,
                spec::MAKEUP_DB.0,
                spec::MAKEUP_DB.1,
                spec::MAKEUP_DB_DEFAULT,
            ),
            high_threshold_db: clamp_finite(
                self.high_threshold_db,
                spec::THRESHOLD_DB.0,
                spec::THRESHOLD_DB.1,
                spec::THRESHOLD_DB_DEFAULT,
            ),
            high_ratio: clamp_finite(
                self.high_ratio,
                spec::RATIO.0,
                spec::RATIO.1,
                spec::RATIO_DEFAULT,
            ),
            high_gain_db: clamp_finite(
                self.high_gain_db,
                spec::MAKEUP_DB.0,
                spec::MAKEUP_DB.1,
                spec::MAKEUP_DB_DEFAULT,
            ),
            attack_ms: clamp_finite(
                self.attack_ms,
                spec::ATTACK_MS.0,
                spec::ATTACK_MS.1,
                spec::ATTACK_MS_DEFAULT,
            ),
            release_ms: clamp_finite(
                self.release_ms,
                spec::RELEASE_MS.0,
                spec::RELEASE_MS.1,
                spec::RELEASE_MS_DEFAULT,
            ),
            mix: clamp_finite(self.mix, spec::MIX.0, spec::MIX.1, spec::MIX_DEFAULT),
            solo_band: self.solo_band.min(3),
            sidechain_low_only: self.sidechain_low_only,
            sidechain_band_mask: self.sidechain_band_mask & 0b111,
            sidechain_band_lo_hz: clamp_finite(
                self.sidechain_band_lo_hz,
                spec::SC_BAND_LO_HZ.0,
                spec::SC_BAND_LO_HZ.1,
                spec::SC_BAND_LO_HZ_DEFAULT,
            ),
            sidechain_band_hi_hz: clamp_finite(
                self.sidechain_band_hi_hz,
                clamp_finite(
                    self.sidechain_band_lo_hz,
                    spec::SC_BAND_LO_HZ.0,
                    spec::SC_BAND_LO_HZ.1,
                    spec::SC_BAND_LO_HZ_DEFAULT,
                ),
                spec::SC_BAND_HI_HZ.1,
                spec::SC_BAND_HI_HZ_DEFAULT,
            ),
            sidechain_duck_db: clamp_finite(
                self.sidechain_duck_db,
                spec::SC_DUCK_DB.0,
                spec::SC_DUCK_DB.1,
                spec::SC_DUCK_DB_DEFAULT,
            ),
        }
    }

    /// 是否会产生可听变化。
    #[must_use]
    pub fn is_active(self) -> bool {
        let s = self.sanitised();
        s.mix > 0.0
            && (s.solo_band != 0
                || s.low_ratio > 1.0
                || s.mid_ratio > 1.0
                || s.high_ratio > 1.0
                || s.low_gain_db != 0.0
                || s.mid_gain_db != 0.0
                || s.high_gain_db != 0.0
                || s.sidechain_duck_db > 0.0)
    }
}

impl Default for MultibandCompParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 2 阶 Butterworth 双二阶（两级级联即 LR4）。
#[derive(Clone, Copy, Debug)]
struct Bq2 {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
}

impl Bq2 {
    const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }

    fn lowpass_bw(&mut self, sr: f32, freq: f32) {
        let w0 = core::f32::consts::TAU * (freq / sr).clamp(0.0005, 0.45);
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) * core::f32::consts::FRAC_1_SQRT_2; // Q = 1/sqrt(2)
        let a0 = 1.0 + alpha;
        self.b0 = (0.5 * (1.0 - cos_w0)) / a0;
        self.b1 = (1.0 - cos_w0) / a0;
        self.b2 = self.b0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn highpass_bw(&mut self, sr: f32, freq: f32) {
        let w0 = core::f32::consts::TAU * (freq / sr).clamp(0.0005, 0.45);
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) * core::f32::consts::FRAC_1_SQRT_2;
        let a0 = 1.0 + alpha;
        self.b0 = (0.5 * (1.0 + cos_w0)) / a0;
        self.b1 = -(1.0 + cos_w0) / a0;
        self.b2 = self.b0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    /// 2 阶全通，其相移与 LR4（低通 + 高通之和）完全一致，用于对齐低频支路与中/高频分频点。
    fn allpass_lr4(&mut self, sr: f32, freq: f32) {
        let w0 = core::f32::consts::TAU * (freq / sr).clamp(0.0005, 0.45);
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) * core::f32::consts::FRAC_1_SQRT_2;
        let a0 = 1.0 + alpha;
        self.b0 = (1.0 - alpha) / a0;
        self.b1 = (-2.0 * cos_w0) / a0;
        self.b2 = 1.0;
        self.a1 = self.b1;
        self.a2 = self.b0;
    }

    #[inline(always)]
    fn tick(&mut self, l: f32, r: f32) -> (f32, f32) {
        let yl = self.b0 * l + self.z1_l;
        self.z1_l = flush_denormal(self.b1 * l - self.a1 * yl + self.z2_l);
        self.z2_l = flush_denormal(self.b2 * l - self.a2 * yl);

        let yr = self.b0 * r + self.z1_r;
        self.z1_r = flush_denormal(self.b1 * r - self.a1 * yr + self.z2_r);
        self.z2_r = flush_denormal(self.b2 * r - self.a2 * yr);
        (yl, yr)
    }
}

/// LR4 立体声分频对（两级 Butterworth 串联）。
#[derive(Clone, Copy, Debug)]
struct Lr4Pair {
    lp1: Bq2,
    lp2: Bq2,
    hp1: Bq2,
    hp2: Bq2,
}

impl Lr4Pair {
    const fn identity() -> Self {
        Self {
            lp1: Bq2::identity(),
            lp2: Bq2::identity(),
            hp1: Bq2::identity(),
            hp2: Bq2::identity(),
        }
    }

    fn reset(&mut self) {
        self.lp1.reset();
        self.lp2.reset();
        self.hp1.reset();
        self.hp2.reset();
    }

    fn set_freq(&mut self, sr: f32, freq: f32) {
        self.lp1.lowpass_bw(sr, freq);
        self.lp2.lowpass_bw(sr, freq);
        self.hp1.highpass_bw(sr, freq);
        self.hp2.highpass_bw(sr, freq);
    }

    #[inline(always)]
    fn split(&mut self, l: f32, r: f32) -> ((f32, f32), (f32, f32)) {
        let (ll1, lr1) = self.lp1.tick(l, r);
        let low = self.lp2.tick(ll1, lr1);
        let (hl1, hr1) = self.hp1.tick(l, r);
        let high = self.hp2.tick(hl1, hr1);
        (low, high)
    }
}

/// 三段多段压缩器运行态（零堆分配）。
#[derive(Clone, Copy, Debug)]
pub struct MultibandComp {
    sample_rate: f32,
    params: MultibandCompParams,
    xover_lo: Lr4Pair,
    xover_hi: Lr4Pair,
    lo_allpass: Bq2,
    last_lo_bits: u32,
    last_hi_bits: u32,
    env: [f32; 3],
    band_gr_db: [f32; 3],
    max_band_reduction_db: [f32; 3],
    /// 三段逐帧衰减 dB 和与计入帧数（平均衰减读数，T-FIX-2020453）。
    band_reduction_db_sum: [f64; 3],
    meter_frames: u64,
    sc_hp: Bq2,
    sc_lp: Bq2,
    last_sc_lo_bits: u32,
    last_sc_hi_bits: u32,
    atk: f32,
    rel: f32,
    slope: [f32; 3],
    makeup: [f32; 3],
    makeup_smooth: [ParamSmoother; 3],
    mix_smooth: ParamSmoother,
    thresh_lin_guard: [f32; 3],
    solo_gain: [f32; 3],
    solo_step: f32,
    has_processed: bool,
}

impl MultibandComp {
    /// 构造默认透明的三段多段压缩器。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let sr = sanitise_sr(sample_rate);
        let mut s = Self {
            sample_rate: sr,
            params: MultibandCompParams::DEFAULT,
            xover_lo: Lr4Pair::identity(),
            xover_hi: Lr4Pair::identity(),
            lo_allpass: Bq2::identity(),
            last_lo_bits: 0,
            last_hi_bits: 0,
            env: [0.0; 3],
            band_gr_db: [0.0; 3],
            max_band_reduction_db: [0.0; 3],
            band_reduction_db_sum: [0.0; 3],
            meter_frames: 0,
            sc_hp: Bq2::identity(),
            sc_lp: Bq2::identity(),
            last_sc_lo_bits: 0,
            last_sc_hi_bits: 0,
            atk: 0.0,
            rel: 0.0,
            slope: [0.0; 3],
            makeup: [1.0; 3],
            makeup_smooth: [
                ParamSmoother::const_with_value(1.0),
                ParamSmoother::const_with_value(1.0),
                ParamSmoother::const_with_value(1.0),
            ],
            mix_smooth: ParamSmoother::const_with_value(MultibandCompParams::DEFAULT.mix),
            thresh_lin_guard: [0.0; 3],
            solo_gain: [1.0; 3],
            solo_step: 1.0 / (0.005 * sr).max(1.0),
            has_processed: false,
        };
        s.mix_smooth.set_sample_rate(sr);
        for sm in &mut s.makeup_smooth {
            sm.set_sample_rate(sr);
        }
        s.update_cached_coeffs();
        s.update_crossovers();
        s
    }

    /// 更改采样率（零分配）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sanitise_sr(sample_rate);
        if sr.to_bits() != self.sample_rate.to_bits() {
            self.sample_rate = sr;
            self.last_lo_bits = 0;
            self.last_hi_bits = 0;
            self.last_sc_lo_bits = 0;
            self.last_sc_hi_bits = 0;
            self.solo_step = 1.0 / (0.005 * sr).max(1.0);
            self.mix_smooth.set_sample_rate(sr);
            for sm in &mut self.makeup_smooth {
                sm.set_sample_rate(sr);
            }
            self.update_cached_coeffs();
            self.update_crossovers();
        }
    }

    /// 更新参数（零分配）。
    pub fn set_params(&mut self, params: MultibandCompParams) {
        self.params = params.sanitised();
        if !self.has_processed {
            let solo = self.params.solo_band;
            self.solo_gain = [
                if solo == 0 || solo == 1 { 1.0 } else { 0.0 },
                if solo == 0 || solo == 2 { 1.0 } else { 0.0 },
                if solo == 0 || solo == 3 { 1.0 } else { 0.0 },
            ];
        }
        self.update_cached_coeffs();
        self.update_crossovers();
    }

    fn update_cached_coeffs(&mut self) {
        let sr = self.sample_rate;
        self.atk = libm::expf(-1.0 / (self.params.attack_ms * 0.001 * sr).max(1.0));
        self.rel = libm::expf(-1.0 / (self.params.release_ms * 0.001 * sr).max(1.0));
        self.slope = [
            1.0 - 1.0 / self.params.low_ratio.max(1.0),
            1.0 - 1.0 / self.params.mid_ratio.max(1.0),
            1.0 - 1.0 / self.params.high_ratio.max(1.0),
        ];
        self.makeup = [
            db_to_lin(self.params.low_gain_db),
            db_to_lin(self.params.mid_gain_db),
            db_to_lin(self.params.high_gain_db),
        ];
        if self.has_processed {
            self.mix_smooth.set_target(self.params.mix);
            for b in 0..3 {
                self.makeup_smooth[b].set_target(self.makeup[b]);
            }
        } else {
            self.mix_smooth.snap_to(self.params.mix);
            for b in 0..3 {
                self.makeup_smooth[b].snap_to(self.makeup[b]);
            }
        }
        self.thresh_lin_guard = [
            db_to_lin(self.params.low_threshold_db) * (1.0 - 1.0e-6),
            db_to_lin(self.params.mid_threshold_db) * (1.0 - 1.0e-6),
            db_to_lin(self.params.high_threshold_db) * (1.0 - 1.0e-6),
        ];
    }

    /// 读取当前参数。
    #[must_use]
    pub const fn params(&self) -> MultibandCompParams {
        self.params
    }

    /// 三段当前增益衰减量（dB，`<= 0.0`，索引 `0=低 / 1=中 / 2=高`），供仪表与测试观测。
    #[must_use]
    pub const fn band_gain_reduction_db(&self) -> [f32; 3] {
        self.band_gr_db
    }

    /// 三段全程最大衰减量（dB，非负数 `>= 0.0`，索引 `0=低 / 1=中 / 2=高`）[P1-7]。
    #[must_use]
    pub const fn max_band_reduction_db(&self) -> [f32; 3] {
        self.max_band_reduction_db
    }

    /// 三段平均衰减量（dB，非负数）：逐帧衰减 dB 的算术均值；
    /// 未计入帧时 `None`。
    #[must_use]
    pub fn mean_band_reduction_db(&self) -> Option<[f32; 3]> {
        if self.meter_frames == 0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        Some(
            self.band_reduction_db_sum
                .map(|sum| (sum / self.meter_frames as f64) as f32),
        )
    }

    /// 三段中的最大增益衰减量（dB，非负数 `>= 0.0`）[P1-7]。
    #[must_use]
    pub fn max_reduction_db(&self) -> f32 {
        self.max_band_reduction_db[0]
            .max(self.max_band_reduction_db[1])
            .max(self.max_band_reduction_db[2])
    }

    /// 最小相位 LR4 分频无前瞻缓冲，恒返回 `0` 帧延迟。
    #[must_use]
    pub const fn latency_frames(&self) -> usize {
        0
    }

    /// 清空全部滤波器与包络状态。
    pub fn reset(&mut self) {
        self.xover_lo.reset();
        self.xover_hi.reset();
        self.lo_allpass.reset();
        self.env = [0.0; 3];
        self.band_gr_db = [0.0; 3];
        self.max_band_reduction_db = [0.0; 3];
        self.band_reduction_db_sum = [0.0; 3];
        self.meter_frames = 0;
        self.sc_hp.reset();
        self.sc_lp.reset();
        let solo = self.params.solo_band;
        self.solo_gain = [
            if solo == 0 || solo == 1 { 1.0 } else { 0.0 },
            if solo == 0 || solo == 2 { 1.0 } else { 0.0 },
            if solo == 0 || solo == 3 { 1.0 } else { 0.0 },
        ];
        self.has_processed = false;
        self.mix_smooth.snap_to(self.params.mix);
        for b in 0..3 {
            self.makeup_smooth[b].snap_to(self.makeup[b]);
        }
    }

    #[inline]
    fn has_active_smoothers(&self) -> bool {
        !self.mix_smooth.is_settled()
            || !self.makeup_smooth[0].is_settled()
            || !self.makeup_smooth[1].is_settled()
            || !self.makeup_smooth[2].is_settled()
    }

    fn update_crossovers(&mut self) {
        let lo_bits = self.params.low_crossover_hz.to_bits();
        if lo_bits != self.last_lo_bits {
            self.xover_lo
                .set_freq(self.sample_rate, self.params.low_crossover_hz);
            self.last_lo_bits = lo_bits;
        }
        let hi_bits = self.params.high_crossover_hz.to_bits();
        if hi_bits != self.last_hi_bits {
            self.xover_hi
                .set_freq(self.sample_rate, self.params.high_crossover_hz);
            self.lo_allpass
                .allpass_lr4(self.sample_rate, self.params.high_crossover_hz);
            self.last_hi_bits = hi_bits;
        }
        let sc_lo_bits = self.params.sidechain_band_lo_hz.to_bits();
        if sc_lo_bits != self.last_sc_lo_bits {
            self.sc_hp
                .highpass_bw(self.sample_rate, self.params.sidechain_band_lo_hz);
            self.last_sc_lo_bits = sc_lo_bits;
        }
        let sc_hi_bits = self.params.sidechain_band_hi_hz.to_bits();
        if sc_hi_bits != self.last_sc_hi_bits {
            self.sc_lp
                .lowpass_bw(self.sample_rate, self.params.sidechain_band_hi_hz);
            self.last_sc_hi_bits = sc_hi_bits;
        }
    }

    /// 原地处理立体声块（自检测模式）。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.process_stereo_inner(left, right, None, 0);
    }

    /// 原地处理立体声块，并使用外部侧链键控信号驱动包络检测（零堆分配）。
    /// - 若 `params.sidechain_band_mask != 0`，按位掩码选频段（bit0=低，bit1=中，bit2=高）；
    /// - 否则按 `sidechain_low_only`（`true` = 仅低频段，`false` = 全三段）。
    pub fn process_stereo_with_key(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        key_l: &[f32],
        key_r: &[f32],
        sidechain_low_only: bool,
    ) {
        let mask = if (self.params.sidechain_band_mask & 0b111) != 0 {
            self.params.sidechain_band_mask & 0b111
        } else if sidechain_low_only {
            0b001
        } else {
            0b111
        };
        self.process_stereo_inner(left, right, Some((key_l, key_r)), mask);
    }

    /// 原地处理立体声块，并使用显式频段位掩码 `band_mask`（bit0=低，bit1=中，bit2=高）驱动外部侧链键控。
    pub fn process_stereo_with_key_mask(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        key_l: &[f32],
        key_r: &[f32],
        band_mask: u8,
    ) {
        self.process_stereo_inner(left, right, Some((key_l, key_r)), band_mask & 0b111);
    }

    fn process_stereo_inner(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        key: Option<(&[f32], &[f32])>,
        band_mask: u8,
    ) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        self.has_processed = true;
        if !self.params.is_active() && !self.has_active_smoothers() {
            self.band_gr_db = [0.0; 3];
            return;
        }
        if let Some((kl, kr)) = key {
            self.process_stereo_loop::<true>(
                &mut left[..frames],
                &mut right[..frames],
                kl,
                kr,
                band_mask,
            );
        } else {
            self.process_stereo_loop::<false>(
                &mut left[..frames],
                &mut right[..frames],
                &[],
                &[],
                0,
            );
        }
    }

    #[inline(always)]
    fn process_stereo_loop<const HAS_KEY: bool>(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        kl: &[f32],
        kr: &[f32],
        band_mask: u8,
    ) {
        let frames = left.len();
        let atk = self.atk;
        let one_minus_atk = 1.0 - atk;
        let rel = self.rel;
        let one_minus_rel = 1.0 - rel;
        let thresh = [
            self.params.low_threshold_db,
            self.params.mid_threshold_db,
            self.params.high_threshold_db,
        ];
        let thresh_lin_guard = self.thresh_lin_guard;
        let slope = self.slope;
        let makeup = self.makeup;
        let makeup_settled = self.makeup_smooth[0].is_settled()
            && self.makeup_smooth[1].is_settled()
            && self.makeup_smooth[2].is_settled();
        let mix_settled = self.mix_smooth.is_settled();
        let mix = self.params.mix;
        let dry = 1.0 - mix;
        let solo = self.params.solo_band;
        let solo_target = [
            if solo == 0 || solo == 1 {
                1.0_f32
            } else {
                0.0_f32
            },
            if solo == 0 || solo == 2 {
                1.0_f32
            } else {
                0.0_f32
            },
            if solo == 0 || solo == 3 {
                1.0_f32
            } else {
                0.0_f32
            },
        ];
        let mut solo_gain = self.solo_gain;
        let solo_step = self.solo_step;
        self.has_processed = true;
        let sc_band = [
            HAS_KEY && (band_mask & 1) != 0,
            HAS_KEY && (band_mask & 2) != 0,
            HAS_KEY && (band_mask & 4) != 0,
        ];
        let sc_duck = [
            if sc_band[0] {
                self.params.sidechain_duck_db
            } else {
                0.0
            },
            if sc_band[1] {
                self.params.sidechain_duck_db
            } else {
                0.0
            },
            if sc_band[2] {
                self.params.sidechain_duck_db
            } else {
                0.0
            },
        ];
        let band_active = [
            slope[0] > 0.0 || sc_duck[0] > 0.0,
            slope[1] > 0.0 || sc_duck[1] > 0.0,
            slope[2] > 0.0 || sc_duck[2] > 0.0,
        ];
        let use_sc_hp = HAS_KEY && self.params.sidechain_band_lo_hz > 20.5;
        let use_sc_lp = HAS_KEY && self.params.sidechain_band_hi_hz < 19_999.5;
        let mut env = self.env;
        let mut band_gr_db = self.band_gr_db;
        let mut max_band_gr = self.max_band_reduction_db;
        let mut band_reduction_db_sum = self.band_reduction_db_sum;
        let mut meter_frames = self.meter_frames;

        for idx in 0..frames {
            let raw_l = left[idx];
            let raw_r = right[idx];
            let in_l = if raw_l.is_finite() { raw_l } else { 0.0 };
            let in_r = if raw_r.is_finite() { raw_r } else { 0.0 };
            let key_peak = if HAS_KEY {
                let mut a = kl
                    .get(idx)
                    .copied()
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                let mut b = kr
                    .get(idx)
                    .copied()
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                if use_sc_hp {
                    (a, b) = self.sc_hp.tick(a, b);
                }
                if use_sc_lp {
                    (a, b) = self.sc_lp.tick(a, b);
                }
                a.abs().max(b.abs())
            } else {
                0.0
            };

            let ((lo_l_raw, lo_r_raw), (mh_l, mh_r)) = self.xover_lo.split(in_l, in_r);
            let (lo_l, lo_r) = self.lo_allpass.tick(lo_l_raw, lo_r_raw);
            let ((mid_l, mid_r), (hi_l, hi_r)) = self.xover_hi.split(mh_l, mh_r);

            let bands = [(lo_l, lo_r), (mid_l, mid_r), (hi_l, hi_r)];
            let mut sum_l = 0.0_f32;
            let mut sum_r = 0.0_f32;
            for b in 0..3 {
                let (bl, br) = bands[b];
                let det = if HAS_KEY && sc_band[b] {
                    key_peak
                } else {
                    bl.abs().max(br.abs())
                };
                let prev_env = env[b];
                let e = flush_denormal(if det > prev_env {
                    atk * prev_env + one_minus_atk * det
                } else {
                    rel * prev_env + one_minus_rel * det
                });
                env[b] = e;
                let band_makeup = if makeup_settled {
                    makeup[b]
                } else {
                    self.makeup_smooth[b].process()
                };
                let (gr_db, g) = if band_active[b] && e > 1.0e-7 && e >= thresh_lin_guard[b] {
                    let db = crate::math::gain_to_db(e);
                    let over = db - thresh[b];
                    if over > 0.0 {
                        let ratio_red = if slope[b] > 0.0 {
                            -over * slope[b]
                        } else {
                            0.0
                        };
                        let duck_red = if HAS_KEY && sc_duck[b] > 0.0 {
                            -sc_duck[b] * (over * (1.0 / 12.0)).min(1.0)
                        } else {
                            0.0
                        };
                        let reduction = ratio_red.min(duck_red);
                        (reduction, crate::math::db_to_gain(reduction) * band_makeup)
                    } else {
                        (0.0, band_makeup)
                    }
                } else {
                    (0.0, band_makeup)
                };
                band_gr_db[b] = gr_db;
                let gr_pos = (-gr_db).max(0.0);
                if gr_pos > max_band_gr[b] {
                    max_band_gr[b] = gr_pos;
                }
                band_reduction_db_sum[b] += f64::from(gr_pos);
                let sg = solo_gain[b];
                let st = solo_target[b];
                let sg_next = if sg < st {
                    (sg + solo_step).min(st)
                } else if sg > st {
                    (sg - solo_step).max(st)
                } else {
                    sg
                };
                solo_gain[b] = sg_next;
                if sg_next > 0.0 {
                    // smoothstep 3t^2 - 2t^3 让独奏切换起止斜率为零，彻底消除咔哒声
                    let w = sg_next * sg_next * (3.0 - 2.0 * sg_next);
                    let wg = g * w;
                    sum_l += bl * wg;
                    sum_r += br * wg;
                }
            }
            meter_frames = meter_frames.saturating_add(1);
            let (cur_mix, cur_dry) = if mix_settled {
                (mix, dry)
            } else {
                let m = self.mix_smooth.process();
                (m, 1.0 - m)
            };
            left[idx] = in_l * cur_dry + sum_l * cur_mix;
            right[idx] = in_r * cur_dry + sum_r * cur_mix;
        }

        self.env = env;
        self.band_gr_db = band_gr_db;
        self.max_band_reduction_db = max_band_gr;
        self.band_reduction_db_sum = band_reduction_db_sum;
        self.meter_frames = meter_frames;
        self.solo_gain = solo_gain;
    }

    /// 原地处理单声道块。
    pub fn process_mono(&mut self, mono: &mut [f32]) {
        if mono.is_empty() {
            return;
        }
        self.has_processed = true;
        if !self.params.is_active() && !self.has_active_smoothers() {
            return;
        }
        let mut scratch = [0.0f32; 256];
        let mut off = 0;
        while off < mono.len() {
            let n = scratch.len().min(mono.len() - off);
            scratch[..n].copy_from_slice(&mono[off..off + n]);
            self.process_stereo(&mut mono[off..off + n], &mut scratch[..n]);
            off += n;
        }
    }

    /// 原地处理单声道块并使用外部侧链键控（零堆分配）。
    pub fn process_mono_with_key(
        &mut self,
        mono: &mut [f32],
        key: &[f32],
        sidechain_low_only: bool,
    ) {
        if mono.is_empty() {
            return;
        }
        self.has_processed = true;
        if !self.params.is_active() && !self.has_active_smoothers() {
            self.band_gr_db = [0.0; 3];
            return;
        }
        let mut scratch = [0.0f32; 256];
        let mut off = 0;
        while off < mono.len() {
            let n = scratch.len().min(mono.len() - off);
            scratch[..n].copy_from_slice(&mono[off..off + n]);
            let key_slice = key.get(off..off + n).unwrap_or(&[]);
            self.process_stereo_with_key(
                &mut mono[off..off + n],
                &mut scratch[..n],
                key_slice,
                key_slice,
                sidechain_low_only,
            );
            off += n;
        }
    }
}

#[inline]
fn db_to_lin(db: f32) -> f32 {
    crate::math::db_to_gain(db)
}

#[inline]
fn clamp_finite(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback
    }
}

#[inline]
fn sanitise_sr(sr: f32) -> f32 {
    if sr.is_finite() && sr >= 8000.0 {
        sr.min(384_000.0)
    } else {
        crate::DEFAULT_SAMPLE_RATE_F32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiband_compresses_muddy_mid_band_without_crushing_high_band() {
        let sr = 48_000.0_f32;
        let mut mb = MultibandComp::new(sr);
        mb.set_params(MultibandCompParams {
            low_crossover_hz: 200.0,
            high_crossover_hz: 2400.0,
            mid_threshold_db: -24.0,
            mid_ratio: 10.0,
            high_ratio: 1.0,
            low_ratio: 1.0,
            attack_ms: 2.0,
            release_ms: 60.0,
            ..MultibandCompParams::DEFAULT
        });

        let n = 4096;
        // 500 Hz 落在中频段：必须被压低
        let mid_sig: Vec<f32> = (0..n)
            .map(|i| 0.5 * libm::sinf(core::f32::consts::TAU * 500.0 * i as f32 / sr))
            .collect();
        let mut ml = mid_sig.clone();
        let mut mr = mid_sig.clone();
        mb.process_stereo(&mut ml, &mut mr);
        let in_mid =
            (mid_sig[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        let out_mid = (ml[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        assert!(
            out_mid < in_mid * 0.55,
            "中频段必须被多段压缩压低: in={in_mid}, out={out_mid}"
        );

        // 6000 Hz 落在高频段（ratio=1.0）：必须保持接近单位增益
        mb.reset();
        let hi_sig: Vec<f32> = (0..n)
            .map(|i| 0.5 * libm::sinf(core::f32::consts::TAU * 6000.0 * i as f32 / sr))
            .collect();
        let mut hl = hi_sig.clone();
        let mut hr = hi_sig.clone();
        mb.process_stereo(&mut hl, &mut hr);
        let in_hi = (hi_sig[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        let out_hi = (hl[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        assert!(
            (out_hi - in_hi).abs() < 0.05,
            "未压缩的高频段必须几乎原样通过: in={in_hi}, out={out_hi}"
        );
    }
    #[test]
    fn multiband_solo_band_isolates_single_band_and_reports_band_gr() {
        let sr = 48_000.0_f32;
        let mut mb = MultibandComp::new(sr);
        mb.set_params(MultibandCompParams {
            low_crossover_hz: 200.0,
            high_crossover_hz: 2400.0,
            low_threshold_db: -24.0,
            low_ratio: 8.0,
            solo_band: 1, // 仅独奏低频段
            attack_ms: 2.0,
            release_ms: 40.0,
            ..MultibandCompParams::DEFAULT
        });

        let n = 4096;
        // 输入 6 kHz 高频：低频独奏时应被强烈衰减
        let mut hi_l: Vec<f32> = (0..n)
            .map(|i| 0.5 * libm::sinf(core::f32::consts::TAU * 6000.0 * i as f32 / sr))
            .collect();
        let mut hi_r = hi_l.clone();
        mb.process_stereo(&mut hi_l, &mut hi_r);
        let rms_hi = (hi_l[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        assert!(rms_hi < 0.02, "低频独奏时 6 kHz 信号应被隔离: rms={rms_hi}");

        // 输入 80 Hz 低频：通过独奏且汇报负的 low band GR
        mb.reset();
        let mut lo_l: Vec<f32> = (0..n)
            .map(|i| 0.5 * libm::sinf(core::f32::consts::TAU * 80.0 * i as f32 / sr))
            .collect();
        let mut lo_r = lo_l.clone();
        mb.process_stereo(&mut lo_l, &mut lo_r);
        let gr = mb.band_gain_reduction_db();
        assert!(gr[0] < -3.0, "低频段应汇报显著增益衰减: gr={gr:?}");
        assert!(
            gr[1].abs() < 1e-3 && gr[2].abs() < 1e-3,
            "中/高频未压缩应为 0 dB: gr={gr:?}"
        );
    }

    #[test]
    fn multiband_external_sidechain_ducks_low_band_only() {
        let sr = 48_000.0_f32;
        let mut mb = MultibandComp::new(sr);
        mb.set_params(MultibandCompParams {
            low_crossover_hz: 220.0,
            high_crossover_hz: 2600.0,
            low_threshold_db: -24.0,
            low_ratio: 10.0,
            mid_threshold_db: -24.0,
            mid_ratio: 10.0,
            attack_ms: 2.0,
            release_ms: 60.0,
            ..MultibandCompParams::DEFAULT
        });

        let n = 4096;
        // 很轻的 80 Hz 贝斯 + 很轻的 1 kHz 泛音（自身均低于 -24 dBFS 阈值）
        let bass_lo: Vec<f32> = (0..n)
            .map(|i| 0.03 * libm::sinf(core::f32::consts::TAU * 80.0 * i as f32 / sr))
            .collect();
        let bass_mid: Vec<f32> = (0..n)
            .map(|i| 0.03 * libm::sinf(core::f32::consts::TAU * 1000.0 * i as f32 / sr))
            .collect();
        // 强劲的外部底鼓侧链键控信号（0.8 峰值 ≈ -1.9 dBFS）
        let kick_key: Vec<f32> = (0..n)
            .map(|i| 0.8 * libm::sinf(core::f32::consts::TAU * 60.0 * i as f32 / sr))
            .collect();

        let mut lo_l = bass_lo.clone();
        let mut lo_r = bass_lo.clone();
        mb.process_stereo_with_key(&mut lo_l, &mut lo_r, &kick_key, &kick_key, true);
        let in_lo = (bass_lo[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        let out_lo = (lo_l[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        assert!(
            out_lo < in_lo * 0.4,
            "外部底鼓侧链应将低频段压低: in={in_lo}, out={out_lo}"
        );

        mb.reset();
        let mut mid_l = bass_mid.clone();
        let mut mid_r = bass_mid.clone();
        mb.process_stereo_with_key(&mut mid_l, &mut mid_r, &kick_key, &kick_key, true);
        let in_mid =
            (bass_mid[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        let out_mid = (mid_l[1024..].iter().map(|x| x * x).sum::<f32>() / (n - 1024) as f32).sqrt();
        assert!(
            (out_mid - in_mid).abs() < in_mid * 0.15,
            "仅低频侧链时中频泛音应保持原样: in={in_mid}, out={out_mid}"
        );
    }

    #[test]
    fn req06_bandpass_sidechain_rejects_out_of_band_and_ducks_in_band() {
        let sr = 48_000.0_f32;
        let n = 4096usize;
        let make_sine = |freq: f32, amp: f32| -> Vec<f32> {
            (0..n)
                .map(|i| amp * libm::sinf(core::f32::consts::TAU * freq * (i as f32) / sr))
                .collect()
        };
        let target_base = make_sine(200.0, 0.5);
        let key_in_band = make_sine(3000.0, 0.8);
        let key_out_band = make_sine(80.0, 0.8);

        let params = MultibandCompParams {
            low_threshold_db: -24.0,
            mid_threshold_db: -24.0,
            high_threshold_db: -24.0,
            sidechain_band_mask: 0b111,
            sidechain_band_lo_hz: 1500.0,
            sidechain_band_hi_hz: 6000.0,
            sidechain_duck_db: 12.0,
            attack_ms: 2.0,
            release_ms: 50.0,
            ..MultibandCompParams::DEFAULT
        };

        let mut mb_in = MultibandComp::new(sr);
        mb_in.set_params(params);
        let mut l_in = target_base.clone();
        let mut r_in = target_base.clone();
        mb_in.process_stereo_with_key(&mut l_in, &mut r_in, &key_in_band, &key_in_band, false);

        let mut mb_out = MultibandComp::new(sr);
        mb_out.set_params(params);
        let mut l_out = target_base.clone();
        let mut r_out = target_base;
        mb_out.process_stereo_with_key(&mut l_out, &mut r_out, &key_out_band, &key_out_band, false);

        let rms = |buf: &[f32]| -> f32 {
            let s: f32 = buf[n / 2..].iter().map(|x| x * x).sum();
            libm::sqrtf(s / ((n / 2) as f32))
        };
        assert!(
            rms(&l_in) < rms(&l_out) * 0.5,
            "in-band sidechain (3kHz) should duck target much deeper than out-of-band (80Hz): rms_in={}, rms_out={}",
            rms(&l_in),
            rms(&l_out)
        );
    }

    #[test]
    fn multiband_solo_band_switch_is_click_free() {
        let sr = 48_000.0_f32;
        let slen = 36_000usize;
        let mut l = vec![0.0_f32; slen];
        let mut r = vec![0.0_f32; slen];
        for i in 0..slen {
            let t = i as f32 / sr;
            let s = 0.2 * libm::sinf(core::f32::consts::TAU * 90.0 * t)
                + 0.2 * libm::sinf(core::f32::consts::TAU * 800.0 * t)
                + 0.2 * libm::sinf(core::f32::consts::TAU * 5500.0 * t);
            l[i] = s;
            r[i] = s;
        }
        let mut mb = MultibandComp::new(sr);
        let mut p = MultibandCompParams::INSERT_SEED;
        p.low_ratio = 3.0;
        p.mid_ratio = 3.0;
        p.high_ratio = 3.0;
        let switches = [(0usize, 0u8), (7200, 1), (14400, 2), (21600, 3), (28800, 0)];
        let mut idx = 0;
        for chunk in (0..slen).step_by(128) {
            let end = (chunk + 128).min(slen);
            while idx < switches.len() && chunk >= switches[idx].0 {
                p.solo_band = switches[idx].1;
                mb.set_params(p);
                idx += 1;
            }
            mb.process_stereo(&mut l[chunk..end], &mut r[chunk..end]);
        }
        // 稳态基线二阶差分（未切换区间的自然最大曲率）
        let steady_max_d2 = l[2000..6000]
            .windows(3)
            .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
            .fold(0.0_f32, f32::max);
        // 在切换点检查二阶差分（突变尖刺）不得超过稳态自然曲率的 1.15 倍（硬切换会产生 3~5 倍尖刺）
        for &(pt, band) in &switches[1..] {
            let d2 = (l[pt] - 2.0 * l[pt - 1] + l[pt - 2]).abs();
            assert!(
                d2 <= steady_max_d2 * 1.15,
                "solo_band -> {band} switch produced click discontinuity d2={d2:.5} (steady={steady_max_d2:.5})"
            );
        }
    }

    #[test]
    fn live_mix_and_makeup_step_is_smoothed() {
        let sr = 48_000.0;
        let mut mb = MultibandComp::new(sr);
        let mut p = MultibandCompParams {
            mix: 0.0,
            low_gain_db: 0.0,
            mid_gain_db: 0.0,
            high_gain_db: 0.0,
            ..MultibandCompParams::DEFAULT
        };
        mb.set_params(p);
        let mut l1 = vec![0.35_f32; 512];
        let mut r1 = l1.clone();
        mb.process_stereo(&mut l1, &mut r1);
        let last_before = l1[511];

        p.mix = 1.0;
        p.low_gain_db = 6.0;
        p.mid_gain_db = 6.0;
        p.high_gain_db = 6.0;
        mb.set_params(p);
        let mut l2 = vec![0.35_f32; 512];
        let mut r2 = l2.clone();
        mb.process_stereo(&mut l2, &mut r2);
        let boundary_jump = (l2[0] - last_before).abs();
        assert!(
            boundary_jump < 0.05,
            "live mix/makeup step should be smoothed without click: jump={boundary_jump:.5}"
        );
    }
}
