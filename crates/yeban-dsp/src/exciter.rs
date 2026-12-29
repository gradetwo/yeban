//! **独立带通谐波激励器（Bandpass Harmonic Exciter）** [ARCH-DSP-001, ARCH-RT-001, ARCH-DET-001]。
//!
//! 信号流：
//! `input -> HPF(lo_hz) -> LPF(hi_hz) -> [1x/2x/4x 过采样非对称 tanh 谐波发生器 + DC 阻断]`
//! `-> HPF(out_lo_hz) -> LPF(out_hi_hz) -> trim_db -> 右声道微延迟(r_delay_ms) -> dry + wet * mix`
//!
//! - 纯 `libm` 数学、零堆分配、实时安全。
//! - 默认 `mix = 0.0` 为完全透明直通。

use crate::math::{fast_tanh_pade76, flush_denormal};
use crate::smoothing::ParamSmoother;

/// 右声道微延迟环形缓冲最大采样数（4096 覆盖 192 kHz 下 20 ms = 3840 采样）。
const MAX_DELAY_SAMPLES: usize = 4096;

/// 独立带通谐波激励器参数（`Copy`，离线与实时共享）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExciterParams {
    /// 输入带通低切频率（Hz，20..=18000，默认 1000）。
    pub lo_hz: f32,
    /// 输入带通高切频率（Hz，100..=20000，默认 10000）。
    pub hi_hz: f32,
    /// 谐波驱动量（dB，0..=36，默认 0）。
    pub drive_db: f32,
    /// 非对称偏置（-1..=1，默认 0；非零引入偶次谐波）。
    pub asym: f32,
    /// 过采样倍率：`0` = 1x，`1` = 2x（默认），`2` = 4x。
    pub oversample: u8,
    /// 谐波输出带通低切频率（Hz，20..=18000，默认 1200）。
    pub out_lo_hz: f32,
    /// 谐波输出带通高切频率（Hz，100..=20000，默认 16000）。
    pub out_hi_hz: f32,
    /// 湿声混合比（0..=1，默认 0 = 旁通）。
    pub mix: f32,
    /// 湿声输出微调增益（dB，-24..=24，默认 0）。
    pub trim_db: f32,
    /// 右声道湿声微延迟（ms，0..=20，默认 0；用于哈斯效应立体声扩展）。
    pub r_delay_ms: f32,
    /// 输出硬上限（dBFS，-24..=0，默认 0）：干湿相加后按 ±ceiling 限幅，防止高驱动推爆。
    pub ceiling_db: f32,
}

impl ExciterParams {
    /// 默认参数（`mix = 0.0`，透明旁通）。
    pub const DEFAULT: Self = Self {
        lo_hz: 1000.0,
        hi_hz: 10_000.0,
        drive_db: 0.0,
        asym: 0.0,
        oversample: 1,
        out_lo_hz: 1200.0,
        out_hi_hz: 16_000.0,
        mix: 0.0,
        trim_db: 0.0,
        r_delay_ms: 0.0,
        ceiling_db: 0.0,
    };

    /// 钳制到合法范围并保证带通上界高于下界。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let lo = clamp_finite(self.lo_hz, 20.0, 18_000.0, 1000.0);
        let hi = clamp_finite(self.hi_hz, (lo * 1.1).max(100.0), 20_000.0, 10_000.0);
        // 显式 0 = 关闭该侧输出滤波（MCP 契约如此承诺）；非零才钳到可用频带。
        let out_lo = if self.out_lo_hz == 0.0 {
            0.0
        } else {
            clamp_finite(self.out_lo_hz, 20.0, 18_000.0, 1200.0)
        };
        let out_hi = if self.out_hi_hz == 0.0 {
            0.0
        } else {
            clamp_finite(
                self.out_hi_hz,
                (out_lo * 1.1).max(100.0),
                20_000.0,
                16_000.0,
            )
        };
        Self {
            lo_hz: lo,
            hi_hz: hi,
            drive_db: clamp_finite(self.drive_db, 0.0, 36.0, 0.0),
            asym: clamp_finite(self.asym, -1.0, 1.0, 0.0),
            oversample: self.oversample.min(2),
            out_lo_hz: out_lo,
            out_hi_hz: out_hi,
            mix: clamp_finite(self.mix, 0.0, 1.0, 0.0),
            trim_db: clamp_finite(self.trim_db, -24.0, 24.0, 0.0),
            r_delay_ms: clamp_finite(self.r_delay_ms, 0.0, 20.0, 0.0),
            ceiling_db: clamp_finite(self.ceiling_db, -24.0, 0.0, 0.0),
        }
    }

    /// 是否会产生可听变化。
    #[must_use]
    pub fn is_active(self) -> bool {
        let s = self.sanitised();
        s.mix > 0.0
    }
}

impl Default for ExciterParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 2 阶立体声 Butterworth 滤波器（用于输入/输出带通）。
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

    fn lowpass(&mut self, sr: f32, freq: f32) {
        let w0 = core::f32::consts::TAU * (freq / sr).clamp(0.0005, 0.45);
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) * core::f32::consts::FRAC_1_SQRT_2;
        let a0 = 1.0 + alpha;
        self.b0 = (0.5 * (1.0 - cos_w0)) / a0;
        self.b1 = (1.0 - cos_w0) / a0;
        self.b2 = self.b0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn highpass(&mut self, sr: f32, freq: f32) {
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

/// 11 阶椭圆多相全通半带滤波器（2× 上采样/下采样，−85 dB 阻带抑制，零堆分配、近零延迟）。
///
/// 传递函数 `H(z) = 0.5 * (A0(z^2) + z^-1 * A1(z^2))`，通带纹波 < 0.0001 dB，
/// 通带边缘 0.405 fs（48 kHz 下 19.45 kHz），阻带边缘 0.595 fs（28.55 kHz）。
#[derive(Clone, Copy, Debug)]
struct HalfbandIir2x {
    // 偶支路 A0（3 节一阶全通）
    a0: [f32; 3],
    // 奇支路 A1（2 节一阶全通）
    a1: [f32; 2],
}

impl HalfbandIir2x {
    const C0: [f32; 3] = [0.056_185_01, 0.408_017_34, 0.867_025_8];
    const C1: [f32; 2] = [0.205_842_2, 0.629_913_4];

    const fn new() -> Self {
        Self {
            a0: [0.0; 3],
            a1: [0.0; 2],
        }
    }

    fn reset(&mut self) {
        self.a0 = [0.0; 3];
        self.a1 = [0.0; 2];
    }

    #[inline(always)]
    fn tick_a0(&mut self, mut x: f32) -> f32 {
        for (s, &c) in self.a0.iter_mut().zip(&Self::C0) {
            let y = c * x + *s;
            *s = flush_denormal(x - c * y);
            x = y;
        }
        x
    }

    #[inline(always)]
    fn tick_a1(&mut self, mut x: f32) -> f32 {
        for (s, &c) in self.a1.iter_mut().zip(&Self::C1) {
            let y = c * x + *s;
            *s = flush_denormal(x - c * y);
            x = y;
        }
        x
    }

    /// 1× → 2× 上采样（补零 ×2 经半带滤波）：`[A0(x), A1(x)]`。
    #[inline(always)]
    fn upsample(&mut self, x: f32) -> [f32; 2] {
        [self.tick_a0(x), self.tick_a1(x)]
    }

    /// 2× → 1× 下采样：`0.5 * (A0(v1) + A1(v0))`（`v0` 相对 `v1` 滞后 1 采样，正好对应 `z^-1`）。
    #[inline(always)]
    fn downsample(&mut self, v: [f32; 2]) -> f32 {
        0.5 * (self.tick_a0(v[1]) + self.tick_a1(v[0]))
    }
}

/// 独立带通谐波激励器运行态（零堆分配）。
#[derive(Clone, Debug)]
pub struct Exciter {
    sample_rate: f32,
    params: ExciterParams,
    in_hp: Bq2,
    in_lp: Bq2,
    out_hp: Bq2,
    out_lp: Bq2,
    last_lo_bits: u32,
    last_hi_bits: u32,
    last_out_lo_bits: u32,
    last_out_hi_bits: u32,
    os_up1_l: HalfbandIir2x,
    os_up2_l: HalfbandIir2x,
    os_dn2_l: HalfbandIir2x,
    os_dn1_l: HalfbandIir2x,
    os_up1_r: HalfbandIir2x,
    os_up2_r: HalfbandIir2x,
    os_dn2_r: HalfbandIir2x,
    os_dn1_r: HalfbandIir2x,
    dc_x_l: f32,
    dc_y_l: f32,
    dc_x_r: f32,
    dc_y_r: f32,
    r_delay_buf: [f32; MAX_DELAY_SAMPLES],
    r_delay_pos: usize,
    drive: f32,
    bias: f32,
    bias_offset: f32,
    trim: f32,
    ceiling: f32,
    dc_r: f32,
    ceil_env: f32,
    ceil_hold_rem: u32,
    ceil_hold_samples: u32,
    ceil_rel_coeff: f32,
    mix_smooth: ParamSmoother,
    trim_smooth: ParamSmoother,
    params_primed: bool,
}

impl Exciter {
    /// 构造默认透明的带通谐波激励器。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let sr = sanitise_sr(sample_rate);
        let mut s = Self {
            sample_rate: sr,
            params: ExciterParams::DEFAULT,
            in_hp: Bq2::identity(),
            in_lp: Bq2::identity(),
            out_hp: Bq2::identity(),
            out_lp: Bq2::identity(),
            last_lo_bits: 0,
            last_hi_bits: 0,
            last_out_lo_bits: 0,
            last_out_hi_bits: 0,
            os_up1_l: HalfbandIir2x::new(),
            os_up2_l: HalfbandIir2x::new(),
            os_dn2_l: HalfbandIir2x::new(),
            os_dn1_l: HalfbandIir2x::new(),
            os_up1_r: HalfbandIir2x::new(),
            os_up2_r: HalfbandIir2x::new(),
            os_dn2_r: HalfbandIir2x::new(),
            os_dn1_r: HalfbandIir2x::new(),
            dc_x_l: 0.0,
            dc_y_l: 0.0,
            dc_x_r: 0.0,
            dc_y_r: 0.0,
            r_delay_buf: [0.0; MAX_DELAY_SAMPLES],
            r_delay_pos: 0,
            drive: 1.0,
            bias: 0.0,
            bias_offset: 0.0,
            trim: 1.0,
            ceiling: 1.0,
            dc_r: libm::expf(-core::f32::consts::TAU * 15.0 / sr),
            ceil_env: 0.0,
            ceil_hold_rem: 0,
            ceil_hold_samples: ((0.0015 * sr) as u32).clamp(16, 512),
            ceil_rel_coeff: libm::expf(-1.0 / (0.030 * sr).max(1.0)),
            mix_smooth: ParamSmoother::const_with_value(ExciterParams::DEFAULT.mix),
            trim_smooth: ParamSmoother::const_with_value(1.0),
            params_primed: false,
        };
        s.mix_smooth.set_sample_rate(sr);
        s.trim_smooth.set_sample_rate(sr);
        s.update_cached_coeffs();
        s.update_filters();
        s
    }

    /// 更改采样率（零分配）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sanitise_sr(sample_rate);
        if sr.to_bits() != self.sample_rate.to_bits() {
            self.sample_rate = sr;
            self.last_lo_bits = 0;
            self.last_hi_bits = 0;
            self.last_out_lo_bits = 0;
            self.last_out_hi_bits = 0;
            self.dc_r = libm::expf(-core::f32::consts::TAU * 15.0 / sr);
            self.ceil_hold_samples = ((0.0015 * sr) as u32).clamp(16, 512);
            self.ceil_rel_coeff = libm::expf(-1.0 / (0.030 * sr).max(1.0));
            self.mix_smooth.set_sample_rate(sr);
            self.trim_smooth.set_sample_rate(sr);
            self.update_filters();
        }
    }

    /// 更新参数（零分配）。
    pub fn set_params(&mut self, params: ExciterParams) {
        self.params = params.sanitised();
        self.update_cached_coeffs();
        if !self.params_primed {
            self.mix_smooth.snap_to(self.params.mix);
            self.trim_smooth.snap_to(self.trim);
        } else {
            self.mix_smooth.set_target(self.params.mix);
            self.trim_smooth.set_target(self.trim);
        }
        self.update_filters();
    }

    fn update_cached_coeffs(&mut self) {
        self.drive = libm::powf(10.0, self.params.drive_db * 0.05);
        self.bias = self.params.asym * 0.5;
        self.bias_offset = fast_tanh_pade76(self.bias);
        self.trim = libm::powf(10.0, self.params.trim_db * 0.05);
        self.ceiling = libm::powf(10.0, self.params.ceiling_db * 0.05);
    }

    /// 读取当前参数。
    #[must_use]
    pub const fn params(&self) -> ExciterParams {
        self.params
    }

    /// 无前瞻延迟（恒返回 0 帧）。
    #[must_use]
    pub const fn latency_frames(&self) -> usize {
        0
    }

    /// 清空全部内部状态。
    pub fn reset(&mut self) {
        self.in_hp.reset();
        self.in_lp.reset();
        self.out_hp.reset();
        self.out_lp.reset();
        self.os_up1_l.reset();
        self.os_up2_l.reset();
        self.os_dn2_l.reset();
        self.os_dn1_l.reset();
        self.os_up1_r.reset();
        self.os_up2_r.reset();
        self.os_dn2_r.reset();
        self.os_dn1_r.reset();
        self.dc_x_l = 0.0;
        self.dc_y_l = 0.0;
        self.dc_x_r = 0.0;
        self.dc_y_r = 0.0;
        self.r_delay_buf.fill(0.0);
        self.r_delay_pos = 0;
        self.ceil_env = 0.0;
        self.ceil_hold_rem = 0;
        self.params_primed = false;
        self.mix_smooth.snap_to(self.params.mix);
        self.trim_smooth.snap_to(self.trim);
    }

    fn update_filters(&mut self) {
        let lo_bits = self.params.lo_hz.to_bits();
        if lo_bits != self.last_lo_bits {
            self.in_hp.highpass(self.sample_rate, self.params.lo_hz);
            self.last_lo_bits = lo_bits;
        }
        let hi_bits = self.params.hi_hz.to_bits();
        if hi_bits != self.last_hi_bits {
            self.in_lp.lowpass(self.sample_rate, self.params.hi_hz);
            self.last_hi_bits = hi_bits;
        }
        let olo_bits = self.params.out_lo_hz.to_bits();
        if olo_bits != self.last_out_lo_bits {
            if self.params.out_lo_hz > 0.0 {
                self.out_hp
                    .highpass(self.sample_rate, self.params.out_lo_hz);
            } else {
                self.out_hp = Bq2::identity();
            }
            self.last_out_lo_bits = olo_bits;
        }
        let ohi_bits = self.params.out_hi_hz.to_bits();
        if ohi_bits != self.last_out_hi_bits {
            if self.params.out_hi_hz > 0.0 {
                self.out_lp.lowpass(self.sample_rate, self.params.out_hi_hz);
            } else {
                self.out_lp = Bq2::identity();
            }
            self.last_out_hi_bits = ohi_bits;
        }
    }

    /// 原地处理立体声块（零堆分配）。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        if !self.params.is_active() && self.mix_smooth.is_settled() && self.trim_smooth.is_settled()
        {
            return;
        }
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        self.params_primed = true;
        let settled = self.mix_smooth.is_settled() && self.trim_smooth.is_settled();
        let drive = self.drive;
        let bias = self.bias;
        let bias_offset = self.bias_offset;
        let os_mode = self.params.oversample;
        let trim = self.trim;
        let ceiling = self.ceiling;
        let mix = self.params.mix;
        let dc_r = self.dc_r;
        let delay_samples = (self.params.r_delay_ms * 0.001 * self.sample_rate)
            .clamp(0.0, (MAX_DELAY_SAMPLES - 2) as f32);
        let delay_int = delay_samples as usize;
        let delay_frac = delay_samples - (delay_int as f32);
        let delay_one_minus_frac = 1.0 - delay_frac;
        let has_delay = delay_samples > 0.0;

        let mut dc_x_l = self.dc_x_l;
        let mut dc_y_l = self.dc_y_l;
        let mut dc_x_r = self.dc_x_r;
        let mut dc_y_r = self.dc_y_r;
        let mut r_delay_pos = self.r_delay_pos;
        let mut ceil_env = self.ceil_env;
        let mut ceil_hold = self.ceil_hold_rem;
        let ceil_hold_samples = self.ceil_hold_samples;
        let ceil_rel = self.ceil_rel_coeff;

        const DELAY_MASK: usize = MAX_DELAY_SAMPLES - 1;

        for idx in 0..frames {
            let dry_l = if left[idx].is_finite() {
                left[idx]
            } else {
                0.0
            };
            let dry_r = if right[idx].is_finite() {
                right[idx]
            } else {
                0.0
            };

            // 1. 输入带通
            let (hp_l, hp_r) = self.in_hp.tick(dry_l, dry_r);
            let (bp_l, bp_r) = self.in_lp.tick(hp_l, hp_r);

            // 2. 1x/2x/4x 真正椭圆半带多相 IIR 过采样非对称 tanh 谐波发生器（-85 dB 抗混叠）
            let (sh_l, sh_r) = match os_mode {
                0 => (
                    fast_tanh_pade76(bp_l * drive + bias) - bias_offset,
                    fast_tanh_pade76(bp_r * drive + bias) - bias_offset,
                ),
                1 => {
                    let u_l = self.os_up1_l.upsample(bp_l);
                    let u_r = self.os_up1_r.upsample(bp_r);
                    let y_l = [
                        fast_tanh_pade76(u_l[0] * drive + bias) - bias_offset,
                        fast_tanh_pade76(u_l[1] * drive + bias) - bias_offset,
                    ];
                    let y_r = [
                        fast_tanh_pade76(u_r[0] * drive + bias) - bias_offset,
                        fast_tanh_pade76(u_r[1] * drive + bias) - bias_offset,
                    ];
                    (self.os_dn1_l.downsample(y_l), self.os_dn1_r.downsample(y_r))
                }
                _ => {
                    let u1_l = self.os_up1_l.upsample(bp_l);
                    let u2_l0 = self.os_up2_l.upsample(u1_l[0]);
                    let u2_l1 = self.os_up2_l.upsample(u1_l[1]);
                    let d2_l0 = self.os_dn2_l.downsample([
                        fast_tanh_pade76(u2_l0[0] * drive + bias) - bias_offset,
                        fast_tanh_pade76(u2_l0[1] * drive + bias) - bias_offset,
                    ]);
                    let d2_l1 = self.os_dn2_l.downsample([
                        fast_tanh_pade76(u2_l1[0] * drive + bias) - bias_offset,
                        fast_tanh_pade76(u2_l1[1] * drive + bias) - bias_offset,
                    ]);
                    let u1_r = self.os_up1_r.upsample(bp_r);
                    let u2_r0 = self.os_up2_r.upsample(u1_r[0]);
                    let u2_r1 = self.os_up2_r.upsample(u1_r[1]);
                    let d2_r0 = self.os_dn2_r.downsample([
                        fast_tanh_pade76(u2_r0[0] * drive + bias) - bias_offset,
                        fast_tanh_pade76(u2_r0[1] * drive + bias) - bias_offset,
                    ]);
                    let d2_r1 = self.os_dn2_r.downsample([
                        fast_tanh_pade76(u2_r1[0] * drive + bias) - bias_offset,
                        fast_tanh_pade76(u2_r1[1] * drive + bias) - bias_offset,
                    ]);
                    (
                        self.os_dn1_l.downsample([d2_l0, d2_l1]),
                        self.os_dn1_r.downsample([d2_r0, d2_r1]),
                    )
                }
            };

            // 3. 一阶 DC 阻断
            let dc_l = flush_denormal(sh_l - dc_x_l + dc_r * dc_y_l);
            dc_x_l = sh_l;
            dc_y_l = dc_l;
            let dc_r_out = flush_denormal(sh_r - dc_x_r + dc_r * dc_y_r);
            dc_x_r = sh_r;
            dc_y_r = dc_r_out;

            // 4. 输出带通 + trim
            let (oh_l, oh_r) = self.out_hp.tick(dc_l, dc_r_out);
            let (wet_l_raw, wet_r_raw) = self.out_lp.tick(oh_l, oh_r);
            let cur_trim = if settled {
                trim
            } else {
                self.trim_smooth.process()
            };
            let wet_l = wet_l_raw * cur_trim;
            let mut wet_r = wet_r_raw * cur_trim;

            // 5. 右声道微延迟（哈斯立体声扩展，MAX_DELAY_SAMPLES = 4096 为 2 的幂）
            self.r_delay_buf[r_delay_pos] = wet_r;
            if has_delay {
                let idx0 = r_delay_pos.wrapping_sub(delay_int) & DELAY_MASK;
                let idx1 = idx0.wrapping_sub(1) & DELAY_MASK;
                wet_r = self.r_delay_buf[idx0] * delay_one_minus_frac
                    + self.r_delay_buf[idx1] * delay_frac;
            }
            r_delay_pos = (r_delay_pos + 1) & DELAY_MASK;

            // 6. 并行叠加（dry + mix * wet）后用零延迟立体声联动峰值包络守卫按 ceiling 限幅，
            //    避免非对称波形在 1× 处硬削波产生直流偏置与基带混叠。
            let cur_mix = if settled {
                mix
            } else {
                self.mix_smooth.process()
            };
            let sum_l = dry_l + wet_l * cur_mix;
            let sum_r = dry_r + wet_r * cur_mix;
            let pk = sum_l.abs().max(sum_r.abs());
            let decayed = if ceil_hold > 0 {
                ceil_hold -= 1;
                ceil_env
            } else {
                flush_denormal(ceil_env * ceil_rel)
            };
            if pk >= decayed {
                ceil_env = pk;
                ceil_hold = ceil_hold_samples;
            } else {
                ceil_env = decayed;
            }
            if ceil_env > ceiling {
                let g = ceiling / ceil_env;
                left[idx] = sum_l * g;
                right[idx] = sum_r * g;
            } else {
                left[idx] = sum_l;
                right[idx] = sum_r;
            }
        }

        self.dc_x_l = dc_x_l;
        self.dc_y_l = dc_y_l;
        self.dc_x_r = dc_x_r;
        self.dc_y_r = dc_y_r;
        self.r_delay_pos = r_delay_pos;
        self.ceil_env = ceil_env;
        self.ceil_hold_rem = ceil_hold;
    }
}

#[inline]
fn sanitise_sr(sample_rate: f32) -> f32 {
    if sample_rate.is_finite() && sample_rate >= 8000.0 {
        sample_rate
    } else {
        crate::DEFAULT_SAMPLE_RATE_F32
    }
}

#[inline]
fn clamp_finite(value: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_output_filters_disable_hpf_and_lpf() {
        let params = ExciterParams {
            lo_hz: 20.0,
            hi_hz: 20_000.0,
            drive_db: 0.0,
            asym: 0.0,
            oversample: 0,
            out_lo_hz: 0.0,
            out_hi_hz: 0.0,
            mix: 1.0,
            trim_db: 0.0,
            r_delay_ms: 0.0,
            ceiling_db: 0.0,
        };
        let sanitised = params.sanitised();
        assert_eq!(sanitised.out_lo_hz, 0.0);
        assert_eq!(sanitised.out_hi_hz, 0.0);
        let sr = 48_000.0_f32;
        let n = 4096usize;
        let mut l: Vec<f32> = (0..n)
            .map(|i| 0.1 * libm::sinf(core::f32::consts::TAU * 100.0 * (i as f32) / sr))
            .collect();
        let mut r = l.clone();
        let mut exc = Exciter::new(sr);
        exc.set_params(params);
        exc.process_stereo(&mut l, &mut r);
        let rms = (l.iter().map(|v| v * v).sum::<f32>() / n as f32).sqrt();
        assert!(
            rms > 0.05,
            "0 = 关闭输出滤波后 100Hz 干声必须直通, 实测 rms={rms}"
        );
    }

    #[test]
    fn default_mix_zero_is_exact_bypass() {
        let mut exc = Exciter::new(48_000.0);
        let orig_l = [0.25_f32, -0.5, 0.75, -0.1];
        let orig_r = [-0.2_f32, 0.4, -0.6, 0.8];
        let mut l = orig_l;
        let mut r = orig_r;
        exc.process_stereo(&mut l, &mut r);
        assert_eq!(l, orig_l);
        assert_eq!(r, orig_r);
    }

    #[test]
    fn asymmetric_drive_generates_even_and_odd_harmonics() {
        let sr = 48_000.0_f32;
        let n = 4096usize;
        let f0 = 2000.0_f32;
        let mut l: Vec<f32> = (0..n)
            .map(|i| 0.4 * libm::sinf(core::f32::consts::TAU * f0 * (i as f32) / sr))
            .collect();
        let mut r = l.clone();
        let orig = l.clone();

        let mut exc = Exciter::new(sr);
        exc.set_params(ExciterParams {
            lo_hz: 800.0,
            hi_hz: 6000.0,
            drive_db: 18.0,
            asym: 0.4,
            oversample: 2,
            out_lo_hz: 1500.0,
            out_hi_hz: 16_000.0,
            mix: 1.0,
            trim_db: 0.0,
            r_delay_ms: 0.0,
            ceiling_db: 0.0,
        });
        exc.process_stereo(&mut l, &mut r);

        // 提取纯湿声（output - dry），在稳态后半段用单频 DFT 检验 2 次 (4kHz) 与 3 次 (6kHz) 谐波
        let wet: Vec<f32> = l.iter().zip(orig.iter()).map(|(a, b)| a - b).collect();
        let dft_mag = |freq: f32| -> f32 {
            let mut re = 0.0_f32;
            let mut im = 0.0_f32;
            let start = n / 2;
            for (k, &s) in wet[start..].iter().enumerate() {
                let ph = core::f32::consts::TAU * freq * (k as f32) / sr;
                re += s * libm::cosf(ph);
                im -= s * libm::sinf(ph);
            }
            libm::hypotf(re, im) / ((n - start) as f32)
        };
        let h2 = dft_mag(4000.0);
        let h3 = dft_mag(6000.0);
        assert!(h2 > 0.01, "expected 2nd harmonic > 0.01, got {h2}");
        assert!(h3 > 0.01, "expected 3rd harmonic > 0.01, got {h3}");
    }

    #[test]
    fn right_channel_delay_shifts_wet_signal() {
        let sr = 48_000.0_f32;
        let mut l = vec![0.0_f32; 512];
        let mut r = vec![0.0_f32; 512];
        l[10] = 0.9;
        r[10] = 0.9;

        let mut exc = Exciter::new(sr);
        exc.set_params(ExciterParams {
            lo_hz: 500.0,
            hi_hz: 12_000.0,
            drive_db: 12.0,
            asym: 0.2,
            oversample: 1,
            out_lo_hz: 500.0,
            out_hi_hz: 16_000.0,
            mix: 1.0,
            trim_db: 0.0,
            r_delay_ms: 4.0, // 192 samples @ 48k
            ceiling_db: 0.0,
        });
        exc.process_stereo(&mut l, &mut r);

        // 在第 200..230 采样处，右声道应有明显延迟到达的湿声能量，而左声道脉冲已衰减
        let r_late: f32 = r[195..230].iter().map(|s| s.abs()).sum();
        let l_late: f32 = l[195..230].iter().map(|s| s.abs()).sum();
        assert!(
            r_late > l_late * 5.0 && r_late > 0.1,
            "expected right delay energy > left late energy: r_late={r_late}, l_late={l_late}"
        );
    }
    #[test]
    fn exciter_ceiling_bounds_high_drive_output() {
        let mut e = Exciter::new(48_000.0);
        let mut p = ExciterParams {
            lo_hz: 1000.0,
            hi_hz: 10_000.0,
            drive_db: 36.0,
            asym: 0.5,
            oversample: 2,
            out_lo_hz: 0.0,
            out_hi_hz: 0.0,
            mix: 1.0,
            trim_db: 24.0,
            r_delay_ms: 0.0,
            ceiling_db: -6.0,
        };
        e.set_params(p);
        let input: Vec<f32> = (0..2048).map(|i| (i as f32 * 0.13).sin() * 0.8).collect();
        let mut l = input.clone();
        let mut r = input.clone();
        e.process_stereo(&mut l, &mut r);
        let ceil = 10f32.powf(-6.0 / 20.0);
        assert!(l.iter().chain(r.iter()).all(|v| v.abs() <= ceil + 1e-5));
        assert!(l.iter().any(|v| v.abs() > ceil * 0.99));
        p.ceiling_db = 0.0;
        p.mix = 0.0;
        e.reset();
        e.set_params(p);
        let mut l = input.clone();
        let mut r = input.clone();
        e.process_stereo(&mut l, &mut r);
        assert!(l.iter().zip(&input).all(|(a, b)| (*a - *b).abs() < 1e-6));
    }

    #[test]
    fn fast_tanh_pade76_matches_libm_within_80db_and_is_monotonic() {
        let mut prev = -2.0_f32;
        let mut max_err = 0.0_f32;
        for i in -20_000..=20_000 {
            let x = (i as f32) * 0.001;
            let approx = crate::math::fast_tanh_pade76(x);
            let exact = libm::tanhf(x);
            let err = (approx - exact).abs();
            if err > max_err {
                max_err = err;
            }
            assert!(
                approx >= prev - 1e-6,
                "monotonicity violated at x={x}: {approx} < {prev}"
            );
            assert!(
                (approx + crate::math::fast_tanh_pade76(-x)).abs() <= 1e-6,
                "odd symmetry violated at x={x}"
            );
            prev = approx;
        }
        assert!(
            max_err < 1.0e-4,
            "fast_tanh_pade76 max error {max_err} exceeded 1e-4 (-80 dB)"
        );
        assert_eq!(crate::math::fast_tanh_pade76(f32::NAN), 0.0);
        assert_eq!(crate::math::fast_tanh_pade76(f32::INFINITY), 1.0);
        assert_eq!(crate::math::fast_tanh_pade76(f32::NEG_INFINITY), -1.0);
    }

    #[test]
    fn exciter_asymmetric_silence_stays_exact_zero() {
        let mut exc = Exciter::new(48_000.0);
        exc.set_params(ExciterParams {
            drive_db: 18.0,
            asym: 0.8,
            oversample: 2,
            mix: 1.0,
            ..ExciterParams::DEFAULT
        });
        let mut l = vec![0.0_f32; 512];
        let mut r = vec![0.0_f32; 512];
        exc.process_stereo(&mut l, &mut r);
        assert!(l.iter().all(|&s| s == 0.0));
        assert!(r.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn exciter_4x_oversampling_suppresses_high_freq_aliasing_and_dc() {
        let sr = 48_000.0_f32;
        let n = 16_384usize;
        let sine7k: Vec<f32> = (0..n)
            .map(|i| 0.35 * libm::sinf(core::f32::consts::TAU * 7_000.0 * i as f32 / sr))
            .collect();
        let dft_mag = |s: &[f32], freq: f32| -> f32 {
            let mut re = 0.0_f64;
            let mut im = 0.0_f64;
            let mut wsum = 0.0_f64;
            let w = core::f64::consts::TAU * f64::from(freq) / f64::from(sr);
            for (i, &x) in s.iter().enumerate() {
                let win = 0.5 - 0.5 * (core::f64::consts::TAU * i as f64 / s.len() as f64).cos();
                let a = w * i as f64;
                re += f64::from(x) * win * a.cos();
                im -= f64::from(x) * win * a.sin();
                wsum += win;
            }
            (2.0 * (re * re + im * im).sqrt() / wsum) as f32
        };
        let run = |os: u8| {
            let mut ex = Exciter::new(sr);
            ex.set_params(ExciterParams {
                lo_hz: 2000.0,
                hi_hz: 12_000.0,
                drive_db: 14.0,
                asym: 0.45,
                oversample: os,
                mix: 1.0,
                ..ExciterParams::DEFAULT
            });
            let mut l = sine7k.clone();
            let mut r = sine7k.clone();
            ex.process_stereo(&mut l, &mut r);
            let mid = &l[n / 4..3 * n / 4];
            let dc =
                (mid.iter().map(|&x| f64::from(x)).sum::<f64>() / mid.len() as f64).abs() as f32;
            let fund = dft_mag(mid, 7_000.0);
            let fold = dft_mag(mid, 20_000.0)
                .max(dft_mag(mid, 13_000.0))
                .max(dft_mag(mid, 6_000.0));
            (dc, fold / fund.max(1e-9))
        };
        let (_, fold_1x) = run(0);
        let (dc_4x, fold_4x) = run(2);
        assert!(
            dc_4x < 1.0e-4,
            "4x asymmetric exciter DC offset must stay < 1e-4, got {dc_4x:.6}"
        );
        // 4x 半带椭圆过采样必须比 1x 至少多抑制 30 dB（幅度比 < 1/31）的折叠混叠
        assert!(
            fold_4x < fold_1x * 0.03 && fold_4x < 1.5e-3,
            "4x folded aliasing not suppressed: 1x={fold_1x:.5}, 4x={fold_4x:.6}"
        );
    }

    #[test]
    fn live_mix_and_trim_step_automation_is_smoothed() {
        let mut ex = Exciter::new(48_000.0);
        let mut p = ExciterParams {
            drive_db: 18.0,
            mix: 0.05,
            trim_db: 0.0,
            oversample: 0,
            ..ExciterParams::DEFAULT
        };
        ex.set_params(p);
        let mut l = vec![0.0f32; 256];
        let mut r = vec![0.0f32; 256];
        for i in 0..256 {
            let v = 0.4 * libm::sinf(core::f32::consts::TAU * 2500.0 * i as f32 / 48_000.0);
            l[i] = v;
            r[i] = v;
        }
        ex.process_stereo(&mut l, &mut r);
        let last_before = l[255];

        p.mix = 1.0;
        p.trim_db = 6.0;
        ex.set_params(p);
        let mut l2 = vec![0.0f32; 256];
        let mut r2 = vec![0.0f32; 256];
        for i in 0..256 {
            let v = 0.4 * libm::sinf(core::f32::consts::TAU * 2500.0 * (256 + i) as f32 / 48_000.0);
            l2[i] = v;
            r2[i] = v;
        }
        ex.process_stereo(&mut l2, &mut r2);
        let delta_jump = (l2[0] - last_before).abs();
        assert!(
            delta_jump < 0.25,
            "exciter live mix/trim step should ramp smoothly, got boundary delta {delta_jump}"
        );
    }
}
