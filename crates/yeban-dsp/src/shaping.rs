//! bitcrusher / shaping EQ / transient shaper。[ARCH-RT-001]

use core::f32::consts::TAU;

use crate::math::{
    clamp_or, db_to_gain, exp2, finite_or_zero, flush_denormal, sanitise_sample_rate,
};

/// RBJ cookbook 要的幅度 `A = 10^(db/40)`。
#[inline]
fn gain_to_a(db: f32) -> f32 {
    db_to_gain(db).sqrt()
}

/// 段首列表里 crusher 提供的最大采样保持除数。
pub const MAX_DIVISOR: f32 = 64.0;

/// transient shaper 的增益硬上限（任何控制量组合都不会超过它）。
pub const MAX_TRANSIENT_GAIN: f32 = 8.0;

/// bitcrusher 的控制量（一个块的有效值）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrushParams {
    /// 量化位数，钳制到 4..16。
    pub bits: f32,
    /// 采样保持除数，钳制到 1..[`MAX_DIVISOR`]。
    pub down: f32,
    /// 抗混叠量，0 = 原始（混叠），1 = 全开。
    pub aa: f32,
    /// 确定性 TPDF dither 量（0..=1，缺省 1）：防止低电平信号在低位深下被量化归零。
    /// 零输入仍保持逐位零；非零信号才叠加 `(u1-u2)*step*dither`。
    pub dither: f32,
    /// 湿声后级增益（dB，-24..=24，缺省 0），用于抵消 `aa` / `down` 的 RMS 下降或衰减输出。
    pub makeup_db: f32,
    /// 干湿混合比（0..=1，缺省 1）：0 = 干声，1 = 全湿（量化/降采样）。
    pub mix: f32,
    /// 输出硬上限（dBFS，-24..=0，缺省 0）：输出按 ±ceiling 限幅，防止被 makeup 推爆。
    pub ceiling_db: f32,
}

impl CrushParams {
    /// 缺省参数（16 bit / 不抽取 / 无抗混叠 = 碾碎器旋钮全在出厂位）。
    pub const DEFAULT: Self = Self {
        bits: 16.0,
        down: 1.0,
        aa: 0.0,
        dither: 1.0,
        makeup_db: 0.0,
        mix: 1.0,
        ceiling_db: 0.0,
    };

    /// 缺省参数。
    #[must_use]
    pub const fn new() -> Self {
        Self::DEFAULT
    }

    /// 与 [`BitCrusher::process`] 入口**同一次**钳制（`process` 直接调本函数，
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            bits: if self.bits.is_finite() {
                self.bits.clamp(4.0, 16.0)
            } else {
                16.0
            },
            down: if self.down.is_finite() {
                self.down.clamp(1.0, MAX_DIVISOR)
            } else {
                1.0
            },
            aa: if self.aa.is_finite() {
                self.aa.clamp(0.0, 1.0)
            } else {
                0.0
            },
            dither: if self.dither.is_finite() {
                self.dither.clamp(0.0, 1.0)
            } else {
                1.0
            },
            makeup_db: if self.makeup_db.is_finite() {
                self.makeup_db.clamp(-24.0, 24.0)
            } else {
                0.0
            },
            mix: if self.mix.is_finite() {
                self.mix.clamp(0.0, 1.0)
            } else {
                1.0
            },
            ceiling_db: if self.ceiling_db.is_finite() {
                self.ceiling_db.clamp(-24.0, 0.0)
            } else {
                0.0
            },
        }
    }
}

impl Default for CrushParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// shaping EQ 的控制量（一个块的有效值），全部以 dB / Hz 计。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqParams {
    /// 低架增益（dB），钳制到 ±24。
    pub low_gain: f32,
    /// 低架转折频率（Hz），钳制到 20..1000。
    pub low_freq: f32,
    /// 中频峰值增益（dB），钳制到 ±24。
    pub mid_gain: f32,
    /// 中频中心频率（Hz），钳制到 20..20000。
    pub mid_freq: f32,
    /// 中频品质因数，钳制到 0.3..24。
    pub mid_q: f32,
    /// 第二中频峰值增益（dB），钳制到 ±24（T-FIX-2005119：规范 §5.1 的 high-mid）。
    pub mid2_gain: f32,
    /// 第二中频中心频率（Hz），钳制到 20..20000。
    pub mid2_freq: f32,
    /// 第二中频品质因数，钳制到 0.3..24。
    pub mid2_q: f32,
    /// 第三中频峰值增益（dB），钳制到 ±24（6 段参量 EQ 扩展）。
    pub mid3_gain: f32,
    /// 第三中频中心频率（Hz），钳制到 20..20000。
    pub mid3_freq: f32,
    /// 第三中频品质因数，钳制到 0.3..24.0（支持窄带鼻音陷波）。
    pub mid3_q: f32,
    /// 第四中频峰值增益（dB），钳制到 ±24（6 段参量 EQ 扩展）。
    pub mid4_gain: f32,
    /// 第四中频中心频率（Hz），钳制到 20..20000。
    pub mid4_freq: f32,
    /// 第四中频品质因数，钳制到 0.3..24.0（支持窄带鼻音陷波）。
    pub mid4_q: f32,
    /// 高架增益（dB），钳制到 ±24。
    pub high_gain: f32,
    /// 高架转折频率（Hz），钳制到 1000..20000。
    pub high_freq: f32,
    /// 低架声场路由：`0` = Stereo（默认），`1` = Mid，`2` = Side。
    pub low_ms: u8,
    /// 第一中频声场路由：`0` = Stereo，`1` = Mid，`2` = Side。
    pub mid_ms: u8,
    /// 第二中频声场路由：`0` = Stereo，`1` = Mid，`2` = Side。
    pub mid2_ms: u8,
    /// 第三中频声场路由：`0` = Stereo，`1` = Mid，`2` = Side。
    pub mid3_ms: u8,
    /// 第四中频声场路由：`0` = Stereo，`1` = Mid，`2` = Side。
    pub mid4_ms: u8,
    /// 高架声场路由：`0` = Stereo，`1` = Mid，`2` = Side。
    pub high_ms: u8,
}

impl Default for EqParams {
    /// 平坦 EQ（所有增益 0 dB）：数学恒等变换。
    fn default() -> Self {
        Self {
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
        }
    }
}

impl EqParams {
    /// 计算指定频率 `freq`（Hz）在采样率 `sample_rate` 下的六段 EQ 复合幅频响应（单位：dB）。
    #[must_use]
    pub fn response_db(&self, freq: f32, sample_rate: f32) -> f32 {
        let sr = sanitise_sample_rate(sample_rate);
        let mut low = Biquad::identity();
        low.low_shelf(
            sr,
            clamp_or(self.low_freq, 20.0, 1000.0, 200.0),
            clamp_or(self.low_gain, -24.0, 24.0, 0.0),
        );
        let mut mid = Biquad::identity();
        mid.peaking(
            sr,
            clamp_or(self.mid_freq, 20.0, 20000.0, 1000.0),
            clamp_or(self.mid_q, 0.3, 24.0, 0.9),
            clamp_or(self.mid_gain, -24.0, 24.0, 0.0),
        );
        let mut mid2 = Biquad::identity();
        mid2.peaking(
            sr,
            clamp_or(self.mid2_freq, 20.0, 20000.0, 3000.0),
            clamp_or(self.mid2_q, 0.3, 24.0, 0.9),
            clamp_or(self.mid2_gain, -24.0, 24.0, 0.0),
        );
        let mut mid3 = Biquad::identity();
        mid3.peaking(
            sr,
            clamp_or(self.mid3_freq, 20.0, 20000.0, 500.0),
            clamp_or(self.mid3_q, 0.3, 24.0, 1.2),
            clamp_or(self.mid3_gain, -24.0, 24.0, 0.0),
        );
        let mut mid4 = Biquad::identity();
        mid4.peaking(
            sr,
            clamp_or(self.mid4_freq, 20.0, 20000.0, 5000.0),
            clamp_or(self.mid4_q, 0.3, 24.0, 1.2),
            clamp_or(self.mid4_gain, -24.0, 24.0, 0.0),
        );
        let mut high = Biquad::identity();
        high.high_shelf(
            sr,
            clamp_or(self.high_freq, 1000.0, 20000.0, 4000.0),
            clamp_or(self.high_gain, -24.0, 24.0, 0.0),
        );
        low.response_db(freq, sr)
            + mid.response_db(freq, sr)
            + mid2.response_db(freq, sr)
            + mid3.response_db(freq, sr)
            + mid4.response_db(freq, sr)
            + high.response_db(freq, sr)
    }
}

/// 中置量化（mid-tread）：全量程分 `2^bits` 级，因此满量程本身落在网格上，
#[inline]
fn quantise(x: f32, step: f32, limit: f32) -> f32 {
    (x / step).round().clamp(-limit, limit) * step
}

/// bitcrusher 状态，每个效果节点一份。
#[derive(Clone, Copy, Debug)]
pub struct BitCrusher {
    /// 两级级联抗混叠单极点状态，每声道一组。
    pre: [[f32; 2]; 2],
    /// 采样保持值，每声道一个。
    hold: [f32; 2],
    /// 两级级联插值单极点状态，每声道一组。
    post: [[f32; 2]; 2],
    /// 当前保持样本内的位置，单位是输入样本。
    phase: f32,
    /// 确定性 dither 的 xorshift 状态（同输入同复位 ⇒ 跨进程逐位一致）。
    rng: u32,
    /// 缓存 `(bits, down, sr)` 对应的量化步长与抗混叠系数（免每块跑 3 次 `exp2`/`expf`）。
    cached_key: (u32, u32, u32),
    cached_step: f32,
    cached_limit: f32,
    cached_pre_coeff: f32,
    cached_post_coeff: f32,
    cached_makeup_bits: u32,
    cached_makeup: f32,
    cached_ceiling_bits: u32,
    cached_ceiling: f32,
}

impl BitCrusher {
    /// 构造：状态归零；`phase` 从一个大于任何除数的值开始，
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pre: [[0.0; 2]; 2],
            hold: [0.0; 2],
            post: [[0.0; 2]; 2],
            phase: MAX_DIVISOR,
            rng: 0x9E37_79B9,
            cached_key: (0, 0, 0),
            cached_step: 0.0,
            cached_limit: 0.0,
            cached_pre_coeff: 0.0,
            cached_post_coeff: 0.0,
            cached_makeup_bits: 0.0_f32.to_bits(),
            cached_makeup: 1.0,
            cached_ceiling_bits: 0.0_f32.to_bits(),
            cached_ceiling: 1.0,
        }
    }

    /// 复位到初始状态。
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// 下一个确定性均匀随机数（0..1）。
    #[inline]
    fn next_dither_unit(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        ((x >> 8) as f32) * (1.0 / 16_777_216.0)
    }

    /// 渲染湿（被碾过）信号。干/湿交叉淡化是调用方的事，
    #[inline(never)]
    pub fn process(
        &mut self,
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
        params: CrushParams,
        sample_rate: f32,
    ) {
        let frames = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        if frames == 0 {
            return;
        }
        out_l[..frames].copy_from_slice(&in_l[..frames]);
        out_r[..frames].copy_from_slice(&in_r[..frames]);
        self.process_in_place(
            &mut out_l[..frames],
            &mut out_r[..frames],
            params,
            sample_rate,
        );
    }

    /// 原地处理立体声缓冲区（零堆分配，零锁，实时安全）。
    #[inline(never)]
    pub fn process_in_place(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        params: CrushParams,
        sample_rate: f32,
    ) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        let params = params.sanitised();
        if params.down == 1.0
            && self.pre == [[0.0; 2]; 2]
            && self.hold == [0.0; 2]
            && self.post == [[0.0; 2]; 2]
            && left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0)
        {
            return;
        }
        let sample_rate = sanitise_sample_rate(sample_rate);
        let key = (
            params.bits.to_bits(),
            params.down.to_bits(),
            sample_rate.to_bits(),
        );
        if self.cached_key != key {
            let levels = exp2(params.bits);
            self.cached_step = 2.0 / levels;
            self.cached_limit = levels * 0.5;
            let decimated = sample_rate / params.down;
            self.cached_pre_coeff =
                (1.0 - libm::expf(-TAU * 0.45 * decimated / sample_rate)).clamp(0.0, 1.0);
            self.cached_post_coeff =
                (1.0 - libm::expf(-TAU * 0.30 * decimated / sample_rate)).clamp(0.0, 1.0);
            self.cached_key = key;
        }
        let step = self.cached_step;
        let limit = self.cached_limit;
        let pre_coeff = self.cached_pre_coeff;
        let post_coeff = self.cached_post_coeff;
        let makeup_bits = params.makeup_db.to_bits();
        if makeup_bits != self.cached_makeup_bits {
            self.cached_makeup_bits = makeup_bits;
            self.cached_makeup = if params.makeup_db == 0.0 {
                1.0
            } else {
                db_to_gain(params.makeup_db)
            };
        }
        let ceiling_bits = params.ceiling_db.to_bits();
        if ceiling_bits != self.cached_ceiling_bits {
            self.cached_ceiling_bits = ceiling_bits;
            self.cached_ceiling = if params.ceiling_db == 0.0 {
                1.0
            } else {
                db_to_gain(params.ceiling_db)
            };
        }
        let makeup = self.cached_makeup;
        let mix = params.mix;
        let ceiling = self.cached_ceiling;
        for i in 0..frames {
            let raw = [finite_or_zero(left[i]), finite_or_zero(right[i])];
            self.phase += 1.0;
            let capture = self.phase >= params.down;
            if capture {
                self.phase -= params.down;
            }
            let mut wet = [0.0f32; 2];
            for (channel, slot) in wet.iter_mut().enumerate() {
                let x = raw[channel];
                self.pre[channel][0] =
                    flush_denormal(self.pre[channel][0] + pre_coeff * (x - self.pre[channel][0]));
                self.pre[channel][1] = flush_denormal(
                    self.pre[channel][1]
                        + pre_coeff * (self.pre[channel][0] - self.pre[channel][1]),
                );
                let source = x + params.aa * (self.pre[channel][1] - x);
                if capture {
                    // TPDF dither：只在非零信号上叠加，零输入保持精确零（避免静音变噪）。
                    let noise = if params.dither > 0.0 && source != 0.0 {
                        let u1 = self.next_dither_unit();
                        let u2 = self.next_dither_unit();
                        (u1 - u2) * step * params.dither
                    } else {
                        0.0
                    };
                    self.hold[channel] = quantise(source + noise, step, limit);
                }
                self.post[channel][0] = flush_denormal(
                    self.post[channel][0]
                        + post_coeff * (self.hold[channel] - self.post[channel][0]),
                );
                self.post[channel][1] = flush_denormal(
                    self.post[channel][1]
                        + post_coeff * (self.post[channel][0] - self.post[channel][1]),
                );
                *slot = (self.hold[channel]
                    + params.aa * (self.post[channel][1] - self.hold[channel]))
                    * makeup;
            }
            let d0 = raw[0];
            let d1 = raw[1];
            left[i] = (d0 * (1.0 - mix) + wet[0] * mix).clamp(-ceiling, ceiling);
            right[i] = (d1 * (1.0 - mix) + wet[1] * mix).clamp(-ceiling, ceiling);
        }
    }
}

impl Default for BitCrusher {
    fn default() -> Self {
        Self::new()
    }
}

/// 一节 RBJ biquad，转置直接 II 型，按 `a0` 归一化。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    /// 每声道的 `[v1, v2]`。
    v: [[f32; 2]; 2],
}

impl Biquad {
    pub(crate) const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            v: [[0.0; 2]; 2],
        }
    }

    #[inline]
    pub(crate) fn is_state_zero(&self) -> bool {
        self.v[0][0] == 0.0 && self.v[0][1] == 0.0 && self.v[1][0] == 0.0 && self.v[1][1] == 0.0
    }

    fn set(&mut self, b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) {
        let inv = 1.0 / a0;
        self.b0 = b0 * inv;
        self.b1 = b1 * inv;
        self.b2 = b2 * inv;
        self.a1 = a1 * inv;
        self.a2 = a2 * inv;
    }

    /// 计算指定频率 `freq`（Hz）在采样率 `sample_rate` 下该 Biquad 滤波器的幅频响应（单位：dB）。
    #[must_use]
    pub(crate) fn response_db(&self, freq: f32, sample_rate: f32) -> f32 {
        let sr = sanitise_sample_rate(sample_rate);
        let f = freq.clamp(1.0, sr * 0.499);
        let w = TAU * (f / sr);
        let (sin_w, cos_w) = libm::sincosf(w);
        let (sin_2w, cos_2w) = libm::sincosf(2.0 * w);

        let num_re = self.b0 + self.b1 * cos_w + self.b2 * cos_2w;
        let num_im = -self.b1 * sin_w - self.b2 * sin_2w;
        let den_re = 1.0 + self.a1 * cos_w + self.a2 * cos_2w;
        let den_im = -self.a1 * sin_w - self.a2 * sin_2w;

        let num_sq = num_re * num_re + num_im * num_im;
        let den_sq = den_re * den_re + den_im * den_im;
        if den_sq <= 1e-12 {
            return 0.0;
        }
        let mag_sq = num_sq / den_sq;
        if mag_sq <= 1e-12 {
            -60.0
        } else {
            10.0 * libm::log10f(mag_sq)
        }
    }

    /// RBJ 低架，斜率 `S = 1`（12 dB/octave 渐近线）。
    fn low_shelf(&mut self, sample_rate: f32, freq: f32, gain_db: f32) {
        let a = gain_to_a(gain_db);
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin * 0.5 * core::f32::consts::SQRT_2;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        self.set(
            a * ((a + 1.0) - (a - 1.0) * cos + two_sqrt_a_alpha),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
            a * ((a + 1.0) - (a - 1.0) * cos - two_sqrt_a_alpha),
            (a + 1.0) + (a - 1.0) * cos + two_sqrt_a_alpha,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos),
            (a + 1.0) + (a - 1.0) * cos - two_sqrt_a_alpha,
        );
    }

    /// RBJ 高架，斜率 `S = 1`。
    fn high_shelf(&mut self, sample_rate: f32, freq: f32, gain_db: f32) {
        let a = gain_to_a(gain_db);
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin * 0.5 * core::f32::consts::SQRT_2;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        self.set(
            a * ((a + 1.0) + (a - 1.0) * cos + two_sqrt_a_alpha),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
            a * ((a + 1.0) + (a - 1.0) * cos - two_sqrt_a_alpha),
            (a + 1.0) - (a - 1.0) * cos + two_sqrt_a_alpha,
            2.0 * ((a - 1.0) - (a + 1.0) * cos),
            (a + 1.0) - (a - 1.0) * cos - two_sqrt_a_alpha,
        );
    }

    /// RBJ 二阶高通（`12 dB/octave` 渐近线），`q = 0.7071` 时是 Butterworth。
    pub(crate) fn highpass(&mut self, sample_rate: f32, freq: f32, q: f32) {
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(0.05));
        self.set(
            (1.0 + cos) * 0.5,
            -(1.0 + cos),
            (1.0 + cos) * 0.5,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        );
    }

    /// RBJ 二阶低通（`12 dB/octave` 渐近线），`q` 定谐振峰。
    pub(crate) fn lowpass(&mut self, sample_rate: f32, freq: f32, q: f32) {
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(0.05));
        self.set(
            (1.0 - cos) * 0.5,
            1.0 - cos,
            (1.0 - cos) * 0.5,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        );
    }

    /// RBJ 二阶带通（峰值 0 dB，`q` 定带宽）。动态 EQ 用它做**侧链检波**：
    pub(crate) fn bandpass(&mut self, sample_rate: f32, freq: f32, q: f32) {
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(0.05));
        self.set(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha);
    }

    /// 清空递推状态，**保留系数**。
    pub(crate) fn clear_state(&mut self) {
        self.v = [[0.0; 2]; 2];
    }

    /// RBJ 峰值均衡，中心 `freq`、带宽 `q`。
    pub(crate) fn peaking(&mut self, sample_rate: f32, freq: f32, q: f32, gain_db: f32) {
        let a = gain_to_a(gain_db);
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(0.05));
        self.set(
            1.0 + alpha * a,
            -2.0 * cos,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos,
            1.0 - alpha / a,
        );
    }

    #[inline(never)]
    pub(crate) fn process_in_place(&mut self, left: &mut [f32], right: &mut [f32], frames: usize) {
        let (a1, a2, b0, b1, b2) = (self.a1, self.a2, self.b0, self.b1, self.b2);
        let (mut lv1, mut lv2) = (self.v[0][0], self.v[0][1]);
        let (mut rv1, mut rv2) = (self.v[1][0], self.v[1][1]);
        for (l_slot, r_slot) in left[..frames].iter_mut().zip(&mut right[..frames]) {
            let lv_raw = *l_slot - a1 * lv1 - a2 * lv2;
            let rv_raw = *r_slot - a1 * rv1 - a2 * rv2;
            let lv = flush_denormal(lv_raw);
            let rv = flush_denormal(rv_raw);
            *l_slot = b0 * lv + b1 * lv1 + b2 * lv2;
            *r_slot = b0 * rv + b1 * rv1 + b2 * rv2;
            lv2 = lv1;
            lv1 = lv;
            rv2 = rv1;
            rv1 = rv;
        }
        self.v[0] = [lv1, lv2];
        self.v[1] = [rv1, rv2];
    }

    /// 将输入净化与两节立体声二阶滤波（四阶级联）融合为单趟寄存器常驻循环：
    /// 消除独立净化趟、第二趟内存读写与逐样本非规格化分支，仅在块尾统一清非规格化状态。
    pub(crate) fn process_cascade2_sanitized(
        s0: &mut Self,
        s1: &mut Self,
        left: &mut [f32],
        right: &mut [f32],
        frames: usize,
    ) {
        let (a1_0, a2_0, b0_0, b1_0, b2_0) = (s0.a1, s0.a2, s0.b0, s0.b1, s0.b2);
        let (a1_1, a2_1, b0_1, b1_1, b2_1) = (s1.a1, s1.a2, s1.b0, s1.b1, s1.b2);
        let (mut lv1_0, mut lv2_0) = (s0.v[0][0], s0.v[0][1]);
        let (mut rv1_0, mut rv2_0) = (s0.v[1][0], s0.v[1][1]);
        let (mut lv1_1, mut lv2_1) = (s1.v[0][0], s1.v[0][1]);
        let (mut rv1_1, mut rv2_1) = (s1.v[1][0], s1.v[1][1]);
        for (l_slot, r_slot) in left[..frames].iter_mut().zip(&mut right[..frames]) {
            let xl = crate::meter::sanitize_sample(*l_slot);
            let xr = crate::meter::sanitize_sample(*r_slot);

            let lv0 = xl - a1_0 * lv1_0 - a2_0 * lv2_0;
            let rv0 = xr - a1_0 * rv1_0 - a2_0 * rv2_0;
            let yl0 = b0_0 * lv0 + b1_0 * lv1_0 + b2_0 * lv2_0;
            let yr0 = b0_0 * rv0 + b1_0 * rv1_0 + b2_0 * rv2_0;
            lv2_0 = lv1_0;
            lv1_0 = lv0;
            rv2_0 = rv1_0;
            rv1_0 = rv0;

            let lv1 = yl0 - a1_1 * lv1_1 - a2_1 * lv2_1;
            let rv1 = yr0 - a1_1 * rv1_1 - a2_1 * rv2_1;
            *l_slot = b0_1 * lv1 + b1_1 * lv1_1 + b2_1 * lv2_1;
            *r_slot = b0_1 * rv1 + b1_1 * rv1_1 + b2_1 * rv2_1;
            lv2_1 = lv1_1;
            lv1_1 = lv1;
            rv2_1 = rv1_1;
            rv1_1 = rv1;
        }
        s0.v[0] = [flush_denormal(lv1_0), flush_denormal(lv2_0)];
        s0.v[1] = [flush_denormal(rv1_0), flush_denormal(rv2_0)];
        s1.v[0] = [flush_denormal(lv1_1), flush_denormal(lv2_1)];
        s1.v[1] = [flush_denormal(rv1_1), flush_denormal(rv2_1)];
    }

    /// 单声道就地处理（**只用声道 0 的状态**）。
    #[inline(never)]
    pub(crate) fn process_mono_in_place(&mut self, buf: &mut [f32], frames: usize) {
        let (a1, a2, b0, b1, b2) = (self.a1, self.a2, self.b0, self.b1, self.b2);
        let (mut v1, mut v2) = (self.v[0][0], self.v[0][1]);
        for x in &mut buf[..frames] {
            let v_raw = *x - a1 * v1 - a2 * v2;
            let v = flush_denormal(v_raw);
            *x = b0 * v + b1 * v1 + b2 * v2;
            v2 = v1;
            v1 = v;
        }
        self.v[0] = [v1, v2];
    }

    /// 单个样本过一节（**只用声道 0 的状态**），与
    #[inline]
    pub(crate) fn process_sample(&mut self, x: f32) -> f32 {
        let v1 = self.v[0][0];
        let v2 = self.v[0][1];
        let v_raw = x - self.a1 * v1 - self.a2 * v2;
        let v = flush_denormal(v_raw);
        let y = self.b0 * v + self.b1 * v1 + self.b2 * v2;
        self.v[0][0] = v;
        self.v[0][1] = v1;
        y
    }
}

/// 按声场路由模式执行双二阶滤波：`0` = Stereo，`1` = Mid-only，`2` = Side-only（零分配栈分块）。
#[inline]
fn process_biquad_ms(
    bq: &mut Biquad,
    left: &mut [f32],
    right: &mut [f32],
    frames: usize,
    ms_mode: u8,
) {
    match ms_mode {
        1 | 2 => {
            const CHUNK: usize = 256;
            let mut m_buf = [0.0f32; CHUNK];
            let mut s_buf = [0.0f32; CHUNK];
            let mut offset = 0usize;
            while offset < frames {
                let n = CHUNK.min(frames - offset);
                for i in 0..n {
                    let l = left[offset + i];
                    let r = right[offset + i];
                    m_buf[i] = 0.5 * (l + r);
                    s_buf[i] = 0.5 * (l - r);
                }
                if ms_mode == 1 {
                    bq.process_mono_in_place(&mut m_buf, n);
                } else {
                    bq.process_mono_in_place(&mut s_buf, n);
                }
                for i in 0..n {
                    left[offset + i] = m_buf[i] + s_buf[i];
                    right[offset + i] = m_buf[i] - s_buf[i];
                }
                offset += n;
            }
        }
        _ => bq.process_in_place(left, right, frames),
    }
}

/// shaping EQ 状态，每个效果节点一份（6 段参量 + 逐段 M/S 路由）。
#[derive(Clone, Copy, Debug)]
pub struct ShapingEq {
    low: Biquad,
    mid: Biquad,
    mid2: Biquad,
    mid3: Biquad,
    mid4: Biquad,
    high: Biquad,
    low_key: [u32; 3],
    mid_key: [u32; 4],
    mid2_key: [u32; 4],
    mid3_key: [u32; 4],
    mid4_key: [u32; 4],
    high_key: [u32; 3],
}

impl ShapingEq {
    /// 四级双二阶滤波器的跨样本状态是否全为零。
    #[inline]
    pub(crate) fn is_state_zero(&self) -> bool {
        self.low.is_state_zero()
            && self.mid.is_state_zero()
            && self.mid2.is_state_zero()
            && self.mid3.is_state_zero()
            && self.mid4.is_state_zero()
            && self.high.is_state_zero()
    }

    /// 构造（四级都是恒等变换）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            low: Biquad::identity(),
            mid: Biquad::identity(),
            mid2: Biquad::identity(),
            mid3: Biquad::identity(),
            mid4: Biquad::identity(),
            high: Biquad::identity(),
            low_key: [0; 3],
            mid_key: [0; 4],
            mid2_key: [0; 4],
            mid3_key: [0; 4],
            mid4_key: [0; 4],
            high_key: [0; 3],
        }
    }

    /// 复位到恒等状态。
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// 原地渲染湿（被均衡）信号（零栈缓冲、零额外拷贝，实时安全）。
    #[inline(never)]
    pub fn process_in_place(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        params: EqParams,
        sample_rate: f32,
    ) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        if self.is_state_zero()
            && left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0)
        {
            return;
        }
        let low_gain = clamp_or(params.low_gain, -24.0, 24.0, 0.0);
        let mid_gain = clamp_or(params.mid_gain, -24.0, 24.0, 0.0);
        let mid2_gain = clamp_or(params.mid2_gain, -24.0, 24.0, 0.0);
        let mid3_gain = clamp_or(params.mid3_gain, -24.0, 24.0, 0.0);
        let mid4_gain = clamp_or(params.mid4_gain, -24.0, 24.0, 0.0);
        let high_gain = clamp_or(params.high_gain, -24.0, 24.0, 0.0);
        let low_active = low_gain != 0.0 || !self.low.is_state_zero();
        let mid_active = mid_gain != 0.0 || !self.mid.is_state_zero();
        let mid2_active = mid2_gain != 0.0 || !self.mid2.is_state_zero();
        let mid3_active = mid3_gain != 0.0 || !self.mid3.is_state_zero();
        let mid4_active = mid4_gain != 0.0 || !self.mid4.is_state_zero();
        let high_active = high_gain != 0.0 || !self.high.is_state_zero();
        if !low_active
            && !mid_active
            && !mid2_active
            && !mid3_active
            && !mid4_active
            && !high_active
        {
            for (l, r) in left[..frames].iter_mut().zip(right[..frames].iter_mut()) {
                *l = finite_or_zero(*l);
                *r = finite_or_zero(*r);
            }
            return;
        }
        let sample_rate = sanitise_sample_rate(sample_rate);
        let sr_bits = sample_rate.to_bits();
        for (l, r) in left[..frames].iter_mut().zip(right[..frames].iter_mut()) {
            *l = finite_or_zero(*l);
            *r = finite_or_zero(*r);
        }
        if low_active {
            let freq = clamp_or(params.low_freq, 20.0, 1000.0, 200.0);
            let key = [sr_bits, freq.to_bits(), low_gain.to_bits()];
            if self.low_key != key {
                self.low.low_shelf(sample_rate, freq, low_gain);
                self.low_key = key;
            }
            process_biquad_ms(&mut self.low, left, right, frames, params.low_ms);
        }
        if mid_active {
            let freq = clamp_or(params.mid_freq, 20.0, 20000.0, 1000.0);
            let q = clamp_or(params.mid_q, 0.3, 24.0, 0.9);
            let key = [sr_bits, freq.to_bits(), q.to_bits(), mid_gain.to_bits()];
            if self.mid_key != key {
                self.mid.peaking(sample_rate, freq, q, mid_gain);
                self.mid_key = key;
            }
            process_biquad_ms(&mut self.mid, left, right, frames, params.mid_ms);
        }
        if mid2_active {
            let freq = clamp_or(params.mid2_freq, 20.0, 20000.0, 3000.0);
            let q = clamp_or(params.mid2_q, 0.3, 24.0, 0.9);
            let key = [sr_bits, freq.to_bits(), q.to_bits(), mid2_gain.to_bits()];
            if self.mid2_key != key {
                self.mid2.peaking(sample_rate, freq, q, mid2_gain);
                self.mid2_key = key;
            }
            process_biquad_ms(&mut self.mid2, left, right, frames, params.mid2_ms);
        }
        if mid3_active {
            let freq = clamp_or(params.mid3_freq, 20.0, 20000.0, 500.0);
            let q = clamp_or(params.mid3_q, 0.3, 24.0, 1.2);
            let key = [sr_bits, freq.to_bits(), q.to_bits(), mid3_gain.to_bits()];
            if self.mid3_key != key {
                self.mid3.peaking(sample_rate, freq, q, mid3_gain);
                self.mid3_key = key;
            }
            process_biquad_ms(&mut self.mid3, left, right, frames, params.mid3_ms);
        }
        if mid4_active {
            let freq = clamp_or(params.mid4_freq, 20.0, 20000.0, 5000.0);
            let q = clamp_or(params.mid4_q, 0.3, 24.0, 1.2);
            let key = [sr_bits, freq.to_bits(), q.to_bits(), mid4_gain.to_bits()];
            if self.mid4_key != key {
                self.mid4.peaking(sample_rate, freq, q, mid4_gain);
                self.mid4_key = key;
            }
            process_biquad_ms(&mut self.mid4, left, right, frames, params.mid4_ms);
        }
        if high_active {
            let freq = clamp_or(params.high_freq, 1000.0, 20000.0, 4000.0);
            let key = [sr_bits, freq.to_bits(), high_gain.to_bits()];
            if self.high_key != key {
                self.high.high_shelf(sample_rate, freq, high_gain);
                self.high_key = key;
            }
            process_biquad_ms(&mut self.high, left, right, frames, params.high_ms);
        }
    }

    /// 渲染湿（被均衡）信号到 `out_*`；干/湿交叉淡化是调用方的事。
    #[inline(never)]
    pub fn process(
        &mut self,
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
        params: EqParams,
        sample_rate: f32,
    ) {
        let frames = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        if frames == 0 {
            return;
        }
        out_l[..frames].copy_from_slice(&in_l[..frames]);
        out_r[..frames].copy_from_slice(&in_r[..frames]);
        self.process_in_place(
            &mut out_l[..frames],
            &mut out_r[..frames],
            params,
            sample_rate,
        );
    }
}

impl Default for ShapingEq {
    fn default() -> Self {
        Self::new()
    }
}

/// 非有限值回落到 `fallback`，否则钳制到 `[min, max]`。
/// transient shaper 的控制量（一个块的有效值）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransientParams {
    /// 上升瞬态被抬升（`+`）或压下去（`-`）的强度，−1..1。
    pub attack_amt: f32,
    /// 下降包络的同一件事，−1..1。
    pub sustain_amt: f32,
}

impl TransientParams {
    /// 缺省参数（两量皆 0 = **逐位恒等**，模块文档与判据
    pub const DEFAULT: Self = Self {
        attack_amt: 0.0,
        sustain_amt: 0.0,
    };

    /// 缺省参数。
    #[must_use]
    pub const fn new() -> Self {
        Self::DEFAULT
    }

    /// 与 [`TransientShaper::process`] 入口**同一次**钳制（`process` 与
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            attack_amt: clamp_or(self.attack_amt, -1.0, 1.0, 0.0),
            sustain_amt: clamp_or(self.sustain_amt, -1.0, 1.0, 0.0),
        }
    }

    /// 本参数是否**恒等**（两量钳制后皆 0 ⇒ 增益恒为 1、输出逐位等于输入，
    #[must_use]
    pub fn is_identity(self) -> bool {
        self.sanitised() == Self::DEFAULT
    }
}

impl Default for TransientParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 整流平滑的转折频率（Hz）。高于任何音符的载频（最低 65 Hz，其整流纹波在
const RECT_HZ: f32 = 200.0;

/// 快跟随器的转折：它在几毫秒内跟上包络。
const FAST_HZ: f32 = 60.0;

/// 瞬态是"快包络与**它自己**的慢平均之差"。持续音会在几十毫秒内落到零——
const SLOW_HZ: f32 = 4.0;

/// `attack = 1` 时满量程起音的分贝增益：`attack = 0.5` 因此把起音移动约 3 dB，
const ATTACK_DB: f32 = 8.5;

/// 下降包络的同一件事。探测器在一次 release 上的偏移只有它在一个 onset 上的
const SUSTAIN_DB: f32 = 22.0;

/// `log2(10) / 20`：把分贝换算成以 2 为底的幂指数。
const DB_TO_LOG2: f32 = 0.166_096_2;

/// transient shaper 状态，每个效果节点一份。
#[derive(Clone, Copy, Debug)]
pub struct TransientShaper {
    /// 两级整流平滑（立体声联动峰值检波，避免声像偏移）。
    rect: [f32; 2],
    /// 快包络跟随器（立体声联动）。
    fast: f32,
    /// 慢包络跟随器（立体声联动）。
    slow: f32,
    /// 缓存采样率对应的三个常数一阶平滑系数（免每块跑 3 次 `libm::expf`）。
    cached_sr_bits: u32,
    rect_coeff: f32,
    fast_coeff: f32,
    slow_coeff: f32,
}

impl TransientShaper {
    /// 构造（状态归零）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            rect: [0.0; 2],
            fast: 0.0,
            slow: 0.0,
            cached_sr_bits: 0,
            rect_coeff: 0.0,
            fast_coeff: 0.0,
            slow_coeff: 0.0,
        }
    }

    /// 复位到初始状态。
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// 全部内部状态是否为零（零字节静音快速路径条件）。
    #[inline]
    pub(crate) fn is_state_zero(&self) -> bool {
        self.rect[0] == 0.0 && self.rect[1] == 0.0 && self.fast == 0.0 && self.slow == 0.0
    }

    /// 渲染湿（被塑形）信号到 `out_*`；干/湿交叉淡化是调用方的事。
    #[inline(never)]
    pub fn process(
        &mut self,
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
        params: TransientParams,
        sample_rate: f32,
    ) {
        let frames = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        if frames == 0 {
            return;
        }
        out_l[..frames].copy_from_slice(&in_l[..frames]);
        out_r[..frames].copy_from_slice(&in_r[..frames]);
        self.process_in_place(
            &mut out_l[..frames],
            &mut out_r[..frames],
            params,
            sample_rate,
        );
    }

    /// 原地处理立体声缓冲区（零堆分配，零锁，实时安全）。
    #[inline(never)]
    pub fn process_in_place(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        params: TransientParams,
        sample_rate: f32,
    ) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        if self.is_state_zero()
            && left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0)
        {
            return;
        }
        let sample_rate = sanitise_sample_rate(sample_rate);
        let sr_bits = sample_rate.to_bits();
        if self.cached_sr_bits != sr_bits {
            self.rect_coeff = one_pole(RECT_HZ, sample_rate);
            self.fast_coeff = one_pole(FAST_HZ, sample_rate);
            self.slow_coeff = one_pole(SLOW_HZ, sample_rate);
            self.cached_sr_bits = sr_bits;
        }
        let rect_coeff = self.rect_coeff;
        let fast_coeff = self.fast_coeff;
        let slow_coeff = self.slow_coeff;
        let params = params.sanitised();
        let attack = params.attack_amt;
        let sustain = params.sustain_amt;
        let neutral = attack == 0.0 && sustain == 0.0;
        let attack_log2 = attack * ATTACK_DB * DB_TO_LOG2;
        let sustain_log2 = sustain * SUSTAIN_DB * DB_TO_LOG2;
        let (mut r0, mut r1) = (self.rect[0], self.rect[1]);
        let mut fast = self.fast;
        let mut slow = self.slow;

        if neutral {
            for (l_slot, r_slot) in left[..frames].iter_mut().zip(&mut right[..frames]) {
                let lx = finite_or_zero(*l_slot);
                let rx = finite_or_zero(*r_slot);
                let peak = lx.abs().max(rx.abs());
                r0 = flush_denormal(r0 + rect_coeff * (peak - r0));
                r1 = flush_denormal(r1 + rect_coeff * (r0 - r1));
                fast = flush_denormal(fast + fast_coeff * (r1 - fast));
                slow = flush_denormal(slow + slow_coeff * (fast - slow));

                *l_slot = lx;
                *r_slot = rx;
            }
        } else {
            for (l_slot, r_slot) in left[..frames].iter_mut().zip(&mut right[..frames]) {
                let lx = finite_or_zero(*l_slot);
                let rx = finite_or_zero(*r_slot);
                let peak = lx.abs().max(rx.abs());
                r0 = flush_denormal(r0 + rect_coeff * (peak - r0));
                r1 = flush_denormal(r1 + rect_coeff * (r0 - r1));
                fast = flush_denormal(fast + fast_coeff * (r1 - fast));
                slow = flush_denormal(slow + slow_coeff * (fast - slow));

                let diff = fast - slow;
                let exp = if diff > 0.0 {
                    attack_log2 * diff / fast.max(1e-6)
                } else if diff < 0.0 {
                    sustain_log2 * diff / slow.max(1e-6)
                } else {
                    0.0
                };
                let gain = if exp == 0.0 {
                    1.0
                } else {
                    exp2(exp).clamp(0.0, MAX_TRANSIENT_GAIN)
                };

                *l_slot = lx * gain;
                *r_slot = rx * gain;
            }
        }
        self.rect = [r0, r1];
        self.fast = fast;
        self.slow = slow;
    }
}

impl Default for TransientShaper {
    fn default() -> Self {
        Self::new()
    }
}

/// 转折频率 `hz` 处的单极点系数。
#[inline]
fn one_pole(hz: f32, sample_rate: f32) -> f32 {
    (1.0 - libm::expf(-TAU * hz / sample_rate)).clamp(0.0, 1.0)
}
#[cfg(test)]
mod transient_shaper_tests {
    use super::*;
    use crate::test_util::assert_close;

    #[test]
    fn default_params_pass_through_bit_exact() {
        let mut shaper = TransientShaper::new();
        let input_l: Vec<f32> = (0..64).map(|i| (i as f32 * 0.37).sin() * 0.8).collect();
        let input_r: Vec<f32> = (0..64).map(|i| (i as f32 * 0.53).cos() * 0.8).collect();
        let mut out_l = input_l.clone();
        let mut out_r = input_r.clone();
        shaper.process_in_place(&mut out_l, &mut out_r, TransientParams::DEFAULT, 48_000.0);
        assert_eq!(out_l, input_l);
        assert_eq!(out_r, input_r);
    }

    #[test]
    fn impulse_first_sample_attack_gain_pinned() {
        // fs 48000, attack 1: first-sample gain =
        // 2^(8.5 * 0.1660962 * (1 - slow_coeff)) with slow_coeff =
        // 1 - exp(-2*pi*4/48000) = 0.00052346 -> 2.6593592.
        let mut shaper = TransientShaper::new();
        let mut left = vec![0.0f32; 4];
        let mut right = vec![0.0f32; 4];
        left[0] = 1.0;
        right[0] = 1.0;
        let params = TransientParams {
            attack_amt: 1.0,
            sustain_amt: 0.0,
        };
        shaper.process_in_place(&mut left, &mut right, params, 48_000.0);
        assert_close(left[0], 2.6593592, 1e-4);
        assert_close(right[0], 2.6593592, 1e-4);
    }

    #[test]
    fn attack_boosts_onset_and_chunked_matches_single_call() {
        // A burst onset is boosted (gain > 1) while the detector rises.
        let mut shaper = TransientShaper::new();
        let params = TransientParams {
            attack_amt: 1.0,
            sustain_amt: 0.0,
        };
        let mut left = vec![1.0f32; 200];
        let mut right = vec![1.0f32; 200];
        shaper.process_in_place(&mut left, &mut right, params, 48_000.0);
        assert!(left[0] > 2.6, "onset not boosted: {}", left[0]);
        assert!(left[100] > 1.0, "mid-burst not boosted: {}", left[100]);
        // Chunked processing must equal one single call: pins the
        // ed7e091b2 register-resident state write-back.
        let mut chunked = TransientShaper::new();
        let mut cl = vec![1.0f32; 200];
        let mut cr = vec![1.0f32; 200];
        chunked.process_in_place(&mut cl[..100], &mut cr[..100], params, 48_000.0);
        chunked.process_in_place(&mut cl[100..], &mut cr[100..], params, 48_000.0);
        assert_eq!(cl, left);
        assert_eq!(cr, right);
    }

    #[test]
    fn sustain_cuts_falling_envelope() {
        // The sustain branch fires only once fast falls below slow, which
        // needs a long charge (fast/slow both near 1.0) followed by a step
        // down to a non-zero level: fast falls fast, slow lags, diff < 0.
        // (A short burst or a decay to zero never drives diff negative
        // while the input is non-zero, so gain stays 1 there.)
        let mut shaper = TransientShaper::new();
        let params = TransientParams {
            attack_amt: 0.0,
            sustain_amt: 1.0,
        };
        let mut left = vec![1.0f32; 2000];
        left.extend(std::iter::repeat_n(0.1f32, 2000));
        let mut right = left.clone();
        shaper.process_in_place(&mut left, &mut right, params, 48_000.0);
        // Before the crossing (sample 2146) gain is exactly 1.
        assert_eq!(left[2050], 0.1);
        // After the crossing the tail is cut: ~0.0515 at sample 2200.
        assert_close(left[2200], 0.0515, 0.005);
        assert!(left[2200] > 0.0);
    }

    #[test]
    fn stereo_linked_detector_preserves_pan_balance_on_panned_transient() {
        let mut shaper = TransientShaper::new();
        let params = TransientParams {
            attack_amt: 1.0,
            sustain_amt: -0.6,
        };
        let mut left = vec![0.0f32; 4000];
        let mut right = vec![0.0f32; 4000];
        for i in 0..2000 {
            let s = (i as f32 * 0.05).sin();
            left[i] = s * 1.0;
            right[i] = s * 0.25;
        }
        for i in 2000..4000 {
            let s = (i as f32 * 0.05).sin();
            left[i] = s * 0.12;
            right[i] = s * 0.03;
        }
        shaper.process_in_place(&mut left, &mut right, params, 48_000.0);
        for i in 0..4000 {
            if right[i].abs() > 1e-5 {
                let ratio = left[i] / right[i];
                assert!(
                    (ratio - 4.0).abs() < 1e-4,
                    "sample {i}: stereo pan ratio drifted to {ratio} (L={}, R={})",
                    left[i],
                    right[i]
                );
            }
        }
    }

    #[test]
    fn bitcrusher_flushes_denormals_to_exact_zero_after_silence() {
        let mut crusher = BitCrusher::new();
        let params = CrushParams {
            bits: 8.0,
            down: 4.0,
            aa: 1.0,
            ..CrushParams::DEFAULT
        };
        let mut l = vec![0.5f32; 64];
        let mut r = vec![-0.5f32; 64];
        crusher.process_in_place(&mut l, &mut r, params, 48_000.0);
        // Feed silence long enough for 1-pole pre/post filters to decay into subnormal zone.
        let mut sil_l = vec![0.0f32; 4096];
        let mut sil_r = vec![0.0f32; 4096];
        crusher.process_in_place(&mut sil_l, &mut sil_r, params, 48_000.0);
        assert_eq!(crusher.pre, [[0.0; 2]; 2]);
        assert_eq!(crusher.post, [[0.0; 2]; 2]);
        assert_eq!(crusher.hold, [0.0; 2]);
    }
}

#[cfg(test)]
mod dither_and_makeup_tests {
    use super::*;

    fn sine(amplitude: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| amplitude * (core::f32::consts::TAU * 1_000.0 * i as f32 / 48_000.0).sin())
            .collect()
    }

    /// `ISS-MY0OQXC5`：低位深 + 低电平信号在缺省 dither 下不再被量化湮灭；关掉 dither 时确实全零。
    #[test]
    fn crush_dither_prevents_low_level_quantisation_annihilation() {
        let frames = 4_096;
        let input = sine(0.03, frames);
        let with_dither = CrushParams {
            bits: 4.0,
            down: 1.0,
            aa: 0.0,
            dither: 1.0,
            ..CrushParams::DEFAULT
        };
        let without_dither = CrushParams {
            dither: 0.0,
            ..with_dither
        };
        let mut crusher = BitCrusher::new();
        let mut l = input.clone();
        let mut r = input.clone();
        crusher.process_in_place(&mut l, &mut r, with_dither, 48_000.0);
        let nonzero = l.iter().filter(|sample| **sample != 0.0).count();
        assert!(nonzero > 100, "dither 后仍几乎全零: nonzero={nonzero}");
        let rms = (l.iter().map(|s| s * s).sum::<f32>() / frames as f32).sqrt();
        assert!(rms > 0.01, "dither 后 RMS 过低: {rms}");

        let mut crusher_off = BitCrusher::new();
        let mut l0 = input.clone();
        let mut r0 = input;
        crusher_off.process_in_place(&mut l0, &mut r0, without_dither, 48_000.0);
        assert!(
            l0.iter().all(|sample| *sample == 0.0),
            "无 dither 应保持量化归零"
        );
    }

    /// `ISS-MY0OQWRD`：makeup_db 必须真的补偿 `aa`/`down` 后的湿声 RMS。
    #[test]
    fn crush_makeup_db_compensates_aa_rms_loss() {
        let frames = 8_192;
        let input = sine(0.5, frames);
        let params = CrushParams {
            bits: 16.0,
            down: 64.0,
            aa: 1.0,
            dither: 0.0,
            ..CrushParams::DEFAULT
        };
        let run = |makeup_db: f32| {
            let mut crusher = BitCrusher::new();
            let mut l = input.clone();
            let mut r = input.clone();
            crusher.process_in_place(
                &mut l,
                &mut r,
                CrushParams {
                    makeup_db,
                    ..params
                },
                48_000.0,
            );
            (l.iter().map(|s| s * s).sum::<f32>() / frames as f32).sqrt()
        };
        let dry = run(0.0);
        let boosted = run(12.0);
        assert!(dry > 0.0);
        assert!(
            boosted > dry * 3.0,
            "12 dB makeup 应约 4x RMS: dry={dry} boosted={boosted}"
        );
    }
}

#[cfg(test)]
mod eq_range_tests {
    use super::*;

    /// `ISS-MY0FOU6S`：EQ 增益与 Q 上限已扩到 ±24 dB / 24，真 notch 不再被旧 ±18 dB / Q6 钳住。
    #[test]
    fn eq_response_accepts_deep_notch_range_and_clamps_at_new_bounds() {
        let notch = EqParams {
            mid_gain: -30.0,
            mid_q: 64.0,
            ..EqParams::default()
        };
        let at_center = notch.response_db(1_000.0, 48_000.0);
        assert!(
            (at_center - (-24.0)).abs() < 0.05,
            "1 kHz 中心应达到 -24 dB 钳制: {at_center}"
        );
        let near = EqParams {
            mid_gain: -30.0,
            mid_q: 24.0,
            ..EqParams::default()
        };
        let off_center = near.response_db(2_000.0, 48_000.0);
        assert!(
            off_center > -3.0,
            "高 Q 陷波应在相邻八度保持干净: {off_center}"
        );
        let shelf = EqParams {
            low_gain: 30.0,
            mid2_q: 18.0,
            ..EqParams::default()
        };
        let low = shelf.response_db(50.0, 48_000.0);
        assert!(
            low > 23.0 && low <= 24.0,
            "低架应钳到 +24 dB（低频渐近）: {low}"
        );
    }

    #[test]
    fn eq_bands_honor_20khz_in_response_and_processing() {
        let params = EqParams {
            mid_freq: 19_000.0,
            mid_gain: 12.0,
            mid_q: 6.0,
            ..EqParams::default()
        };
        let at_19k = params.response_db(19_000.0, 48_000.0);
        let at_16k = params.response_db(16_000.0, 48_000.0);
        assert!(
            (at_19k - 12.0).abs() < 0.2 && at_19k > at_16k + 4.0,
            "19 kHz 峰值必须落在 19 kHz 而非被钳死在 16 kHz: at_19k={at_19k}, at_16k={at_16k}"
        );
        let mut eq = ShapingEq::new();
        let n = 1024;
        let mut l: Vec<f32> = (0..n)
            .map(|i| 0.1 * libm::sinf(core::f32::consts::TAU * 19_000.0 * i as f32 / 48_000.0))
            .collect();
        let mut r = l.clone();
        let in_rms = (l[256..].iter().map(|v| v * v).sum::<f32>() / (n - 256) as f32).sqrt();
        eq.process_in_place(&mut l, &mut r, params, 48_000.0);
        let out_rms = (l[256..].iter().map(|v| v * v).sum::<f32>() / (n - 256) as f32).sqrt();
        assert!(
            out_rms / in_rms > 3.2,
            "ShapingEq 必须在 19 kHz 给出约 +12 dB (~4x) 增益: ratio={}",
            out_rms / in_rms
        );
    }
    #[test]
    fn crush_mix_trim_and_ceiling_are_bounded() {
        let input: Vec<f32> = (0..2048).map(|i| (i as f32 * 0.11).sin() * 1.8).collect();
        let params = CrushParams {
            bits: 8.0,
            down: 6.0,
            aa: 0.0,
            dither: 0.0,
            makeup_db: 0.0,
            mix: 0.0,
            ceiling_db: 0.0,
        };
        let mut crusher = BitCrusher::new();
        let mut l = input.clone();
        let mut r = input.clone();
        crusher.process_in_place(&mut l, &mut r, params, 48_000.0);
        for (out, &dry) in l.iter().zip(&input) {
            assert!(
                (out - dry.clamp(-1.0, 1.0)).abs() < 1e-6,
                "mix=0 应输出干声（再经 ceiling）: {out} vs {dry}"
            );
        }
        let params = CrushParams {
            mix: 1.0,
            makeup_db: 12.0,
            ceiling_db: -6.0,
            ..params
        };
        let mut l = input.clone();
        let mut r = input.clone();
        crusher.reset();
        crusher.process_in_place(&mut l, &mut r, params, 48_000.0);
        let ceiling = db_to_gain(-6.0);
        assert!(
            l.iter().all(|v| v.abs() <= ceiling + 1e-6),
            "ceiling -6dB 应钳住输出"
        );
        assert!(
            l.iter().any(|v| v.abs() > ceiling * 0.99),
            "应确实推到 ceiling 附近"
        );
    }
}
