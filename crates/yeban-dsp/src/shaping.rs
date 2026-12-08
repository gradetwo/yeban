//! bitcrusher / shaping EQ / transient shaper。[ARCH-RT-001]
//!
//! Ported from synth-core (MIT, Copyright (c) 2026 GROOVE SYNTH GS-1 contributors)
//! `src/fx_shaping.rs`。
//!
//! 三者都是普通 Rust：每个效果节点一个定长状态块，无分配、无 C 桥接口。
//! 每个节点持有自己的状态——这正是让路由图把一台 crusher 与一台 EQ 放在两个
//! 不同位置而不共享滤波器的原因。
//!
//! # bitcrusher
//!
//! `bits`（4..16）的量化器后面跟一个 `down`（1..64）的采样保持——采样率被
//! `down` 整除，因此频率为 `f` 的正弦会在 `k·(sr/down) ± f` 处产生镜像，
//! 而高于抽取后 Nyquist 的一切都会折回。抗混叠控制 `aa` 在分频器**之前**混入
//! 两级级联单极点低通（转折在抽取后的 Nyquist），**之后**再混入两级来给阶梯
//! 插值。`aa = 0` 时 crusher 就是原始、混叠的那一个，这正是"镜像随 aa 上升而
//! 下降"这两条断言有意义的前提。
//!
//! # shaping EQ
//!
//! 四级串联的 RBJ biquad：低架、可扫的中频峰值、第二中频峰值、高架。系数按块计算，用 `exp2`
//! 而不是 `pow`（四个 EQ 旋钮不值得链入 libm 的 `pow`），并用 `a0` 归一化。
//! 增益为 0 dB 的频段在数学上是恒等变换，因此平坦 EQ 是真正的旁通。
//!
//! # transient shaper
//!
//! 对整流信号先用快包络跟随器、再用一个更慢的跟随器去追它：上升时快的领先，
//! 下降时快的滞后，而稳态音符上两者相等、差值恰好为零。`attack_amt` 缩放差值
//! 的领先半边，`sustain_amt` 缩放滞后半边，都以分贝计。两者都为 0 时是数学恒等
//! ——增益恰好是 1、输出逐位等于输入。
//!
//! 整流器用两个远高于任何音符载频的极点平滑，因此持续音的纹波在取瞬态之前就
//! 没了；没有这一步，shaper 会以两倍于音符自身的频率对它做增益调制，门禁会把它
//! 读成谐波失真。两个跟随器随后只看到包络，而且慢的那个追的是快的那个而不是原始
//! 信号，因此持续音会在几十毫秒内回到单位增益，而不是整段音符都保持抬升。
//!
//! 增益是 `2^(dB/6)`（即恰好 `dB` 分贝），硬钳在 `[0, 8]` 内，因此任何控制量组合
//! 都不可能让信号反相或发散。
//!
//! ## 与来源的差异
//!
//! 1. `process` 去掉冗余的 `frames` 参数（改取四个缓冲区的较短长度）：
//!    来源允许 `frames` 大于缓冲区长度，那是实时路径上的越界 panic；
//! 2. `gain_to_a` 收敛到 [`crate::math::db_to_gain`] 的平方根
//!    （`10^(db/40) == sqrt(10^(db/20))`），避免第二份 dB 换算常量漂移；
//! 3. 三个效果类型与三个参数结构都补上 `Default`（工作区 `clippy::all` 要求
//!    `new()` 与 `Default` 成对），并给全部公开字段补上规范 ID 标注的文档；
//! 4. 采样率一律经过 [`crate::math::sanitise_sample_rate`] 钳制。
//!
//! ## 测试口径（重要）
//!
//! 来源的测试模块分两半：一半直接测 DSP 结构，另一半通过 `crate::engine::Engine`
//! 与 `crate::params` 渲染（`engine_dry_path_is_bit_exact_when_the_mix_is_zero`、
//! `engine_transient_*`、`engine_crush_quantises_and_mirrors`、
//! `engine_eq_bands_match_their_gain`、`abrupt_changes_stay_bounded_and_finite`）。
//! 后者是**引擎层**测试，本 crate 没有（也不该有）`Engine`，因此不移植；
//! 其中"参数被猛砸时仍然有界且有限"这条被重新落到 DSP 层实现为
//! `abrupt_parameter_slams_stay_bounded`，其它四条登记在
//! `docs/ledger/dsp-core-provenance.md` 的待办里（归属 `yeban-engine`）。
//!
//! ## 非有限输入样本（本轮补齐）
//!
//! 三个效果节点都持有**递归**状态：crusher 的两级抗混叠单极点与两级插值单极点、
//! EQ 的四个转置直接 II 型 biquad 的 `v1`/`v2`、transient shaper 的整流与两个
//! 包络跟随器。任何一处写进 `NaN`／`±∞`，`s += c · (x − s)` 的每一次迭代都把它
//! 原样留下（`NaN · c = NaN`、`∞ · 0.5 = ∞`），**输入恢复干净也回不来**
//! —— 三个类型的 `reset` 是唯一出路。实时路径上无法报错，只能在入口回落。
//!
//! ⇒ 三个 `process` 在读取输入样本处过 `math::finite_or_zero`：`NaN` 与 `±∞`
//! 归 `0.0`，**有限样本逐位不变**（既有音色、既有频谱判据与
//! `abrupt_parameter_slams_stay_bounded` 一个比特都不改）。
//!
//! ⚠ transient shaper 的症状**不是**非有限输出：`exp2`（本 crate 的版本）对非有限
//! 输入返回 `0`，因此中毒后增益恒为 `0`、湿信号恒为 `0` —— 输出**有限但永久错**。
//! 这正是判据必须写成"与'该样本换成 `0.0`'的对照运行逐位相同"、而不能只写
//! "输出有限"的原因。
//!
//! ⚠ 守卫**不**覆盖"有限但极大"的输入（`3e38 · 8` 仍可能溢出成 `∞`）；那条归
//! 调用方的电平口径管（同 `math::finite_or_zero` 的文档）。

use core::f32::consts::TAU;

use crate::math::{db_to_gain, exp2, finite_or_zero, sanitise_sample_rate};

/// RBJ cookbook 要的幅度 `A = 10^(db/40)`。
///
/// `10^(db/40) == sqrt(10^(db/20))`，因此直接复用 [`db_to_gain`]，
/// 全 crate 只有一处 dB 换算常量。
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
}

impl CrushParams {
    /// 缺省参数（16 bit / 不抽取 / 无抗混叠 = 碾碎器旋钮全在出厂位）。
    ///
    /// ⚠ 这组缺省**不是**逐位恒等：16 bit 量化步长 3.05e-5 仍会改写低位。
    /// 它只是"器件在场但未调"的基线，不是旁通（与瞬态塑形的 (0, 0) 不同）。
    pub const DEFAULT: Self = Self {
        bits: 16.0,
        down: 1.0,
        aa: 0.0,
    };

    /// 缺省参数。
    #[must_use]
    pub const fn new() -> Self {
        Self::DEFAULT
    }

    /// 与 [`BitCrusher::process`] 入口**同一次**钳制（`process` 直接调本函数，
    /// ⛔ 不复制第二份规则）：bits 钳 4..16（非有限 → 16）、down 钳
    /// 1..[`MAX_DIVISOR`]（非有限 → 1）、aa 钳 0..1（非有限 → 0）。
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
    /// 低架增益（dB），钳制到 ±18。
    pub low_gain: f32,
    /// 低架转折频率（Hz），钳制到 20..1000。
    pub low_freq: f32,
    /// 中频峰值增益（dB），钳制到 ±18。
    pub mid_gain: f32,
    /// 中频中心频率（Hz），钳制到 200..8000。
    pub mid_freq: f32,
    /// 中频品质因数，钳制到 0.3..6。
    pub mid_q: f32,
    /// 第二中频峰值增益（dB），钳制到 ±18（T-FIX-2005119：规范 §5.1 的 high-mid）。
    pub mid2_gain: f32,
    /// 第二中频中心频率（Hz），钳制到 200..8000。
    pub mid2_freq: f32,
    /// 第二中频品质因数，钳制到 0.3..6。
    pub mid2_q: f32,
    /// 高架增益（dB），钳制到 ±18。
    pub high_gain: f32,
    /// 高架转折频率（Hz），钳制到 1000..16000。
    pub high_freq: f32,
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
            high_gain: 0.0,
            high_freq: 4000.0,
        }
    }
}

impl EqParams {
    /// 计算指定频率 `freq`（Hz）在采样率 `sample_rate` 下的四段 EQ 复合幅频响应（单位：dB）。
    #[must_use]
    pub fn response_db(&self, freq: f32, sample_rate: f32) -> f32 {
        let sr = sanitise_sample_rate(sample_rate);
        let mut low = Biquad::identity();
        low.low_shelf(
            sr,
            clamp_or(self.low_freq, 20.0, 1000.0, 200.0),
            clamp_or(self.low_gain, -18.0, 18.0, 0.0),
        );
        let mut mid = Biquad::identity();
        mid.peaking(
            sr,
            clamp_or(self.mid_freq, 200.0, 8000.0, 1000.0),
            clamp_or(self.mid_q, 0.3, 6.0, 0.9),
            clamp_or(self.mid_gain, -18.0, 18.0, 0.0),
        );
        let mut mid2 = Biquad::identity();
        mid2.peaking(
            sr,
            clamp_or(self.mid2_freq, 200.0, 8000.0, 3000.0),
            clamp_or(self.mid2_q, 0.3, 6.0, 0.9),
            clamp_or(self.mid2_gain, -18.0, 18.0, 0.0),
        );
        let mut high = Biquad::identity();
        high.high_shelf(
            sr,
            clamp_or(self.high_freq, 1000.0, 16000.0, 4000.0),
            clamp_or(self.high_gain, -18.0, 18.0, 0.0),
        );
        low.response_db(freq, sr)
            + mid.response_db(freq, sr)
            + mid2.response_db(freq, sr)
            + high.response_db(freq, sr)
    }
}

/// 中置量化（mid-tread）：全量程分 `2^bits` 级，因此满量程本身落在网格上，
/// 钳制永远不会停在两个网格点之间。16 bit 的步长是 3.05e-5，4 bit 是 0.125。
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
}

impl BitCrusher {
    /// 构造：状态归零；`phase` 从一个大于任何除数的值开始，
    /// 因此第一个样本就会被捕获，而不是先输出 `down` 个样本的静音。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pre: [[0.0; 2]; 2],
            hold: [0.0; 2],
            post: [[0.0; 2]; 2],
            phase: MAX_DIVISOR,
        }
    }

    /// 复位到初始状态。
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// 渲染湿（被碾过）信号。干/湿交叉淡化是调用方的事，
    /// 这正是让 `mix = 0` 成为逐位旁通的原因。
    ///
    /// 各缓冲区取较短长度，不做任何分配 [ARCH-RT-001]。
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
    ///
    /// 与 [`Self::process`] 逐样本同式：每个样本先把左右读进 `raw` 再写回，
    /// 声道之间不交叉读 ⇒ 输入输出同缓冲别名安全（与
    /// `TransientShaper::process_in_place` 同一条理由、同一款镜像）。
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
        let levels = exp2(params.bits);
        let step = 2.0 / levels;
        let limit = levels * 0.5;
        let decimated = sample_rate / params.down;
        let pre_coeff = (1.0 - libm::expf(-TAU * 0.45 * decimated / sample_rate)).clamp(0.0, 1.0);
        let post_coeff = (1.0 - libm::expf(-TAU * 0.30 * decimated / sample_rate)).clamp(0.0, 1.0);
        for i in 0..frames {
            // 入口守卫见模块文档"非有限输入样本"一节。有限样本逐位不变。
            let raw = [finite_or_zero(left[i]), finite_or_zero(right[i])];
            self.phase += 1.0;
            let capture = self.phase >= params.down;
            if capture {
                self.phase -= params.down;
            }
            let mut wet = [0.0f32; 2];
            for (channel, slot) in wet.iter_mut().enumerate() {
                let x = raw[channel];
                self.pre[channel][0] += pre_coeff * (x - self.pre[channel][0]);
                self.pre[channel][1] += pre_coeff * (self.pre[channel][0] - self.pre[channel][1]);
                // `aa = 0` 保留原始输入，因此只有量化器与分频器在塑造信号。
                let source = x + params.aa * (self.pre[channel][1] - x);
                if capture {
                    self.hold[channel] = quantise(source, step, limit);
                }
                self.post[channel][0] += post_coeff * (self.hold[channel] - self.post[channel][0]);
                self.post[channel][1] +=
                    post_coeff * (self.post[channel][0] - self.post[channel][1]);
                *slot =
                    self.hold[channel] + params.aa * (self.post[channel][1] - self.hold[channel]);
            }
            left[i] = wet[0];
            right[i] = wet[1];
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
    ///
    /// 通道条的低切级（`#341`）用它。⛔ 它**不是** `low_shelf(gain = -∞)`：
    /// 低架在转折点以下趋于常值衰减，高通趋于零 —— 前者压不干净次声，后者才是"切掉"。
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
    ///
    /// 与 [`Self::highpass`] 同一套 RBJ 系数表：`b0 = (1 − cos)/2`、`b1 = 1 − cos`、
    /// `b2 = (1 − cos)/2`、`a0 = 1 + alpha`、`a1 = −2cos`、`a2 = 1 − alpha`，
    /// `alpha = sin/(2q)`。Web Audio 的 `BiquadFilterNode` 低通就是这一节
    ///（缺省 `Q = 1`）；Anatomy 底鼓的 sub 低通（140 Hz）用它。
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
    /// 只看被处理的那个频带，⛔ 不看全带宽 —— 否则一记大鼓就会把中频压下去。
    pub(crate) fn bandpass(&mut self, sample_rate: f32, freq: f32, q: f32) {
        let w0 = TAU * (freq / sample_rate);
        let (sin, cos) = libm::sincosf(w0);
        let alpha = sin / (2.0 * q.max(0.05));
        self.set(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha);
    }

    /// 清空递推状态，**保留系数**。
    ///
    /// 与 `ShapingEq::reset`（整只换新，系数回恒等）不同：通道条的 mono-maker
    /// 在换参数时**不清状态**（§「set_params 不清状态」），只有在 `ChannelStrip::reset`
    /// 里才需要把积分器归零而不动已经配好的低通系数。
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
            // 清零 IEEE-754 次正规数（< 1.175e-38，低于 -758 dBFS），避免衰减尾触发 x86 次正规微码陷阱。
            let lv = if lv_raw.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                lv_raw
            };
            let rv = if rv_raw.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                rv_raw
            };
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

    /// 单声道就地处理（**只用声道 0 的状态**）。
    ///
    /// 动态 EQ 的侧链检波器走这条路：检波只关心"这个频带此刻有多响"，
    /// 与左右无关。⛔ 不要把它和 [`Self::process_in_place`] 混用在同一个实例上 ——
    /// 两者共享 `v[0]`，交替调用会把两条递推搅在一起。
    #[inline(never)]
    pub(crate) fn process_mono_in_place(&mut self, buf: &mut [f32], frames: usize) {
        let (a1, a2, b0, b1, b2) = (self.a1, self.a2, self.b0, self.b1, self.b2);
        let (mut v1, mut v2) = (self.v[0][0], self.v[0][1]);
        for x in &mut buf[..frames] {
            let v_raw = *x - a1 * v1 - a2 * v2;
            let v = if v_raw.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                v_raw
            };
            *x = b0 * v + b1 * v1 + b2 * v2;
            v2 = v1;
            v1 = v;
        }
        self.v[0] = [v1, v2];
    }

    /// 单个样本过一节（**只用声道 0 的状态**），与
    /// [`Self::process_mono_in_place`] 同一条递推（转置直接 II 型），
    /// 给逐样本声部（Anatomy 底鼓的三层滤波）用。
    #[inline]
    pub(crate) fn process_sample(&mut self, x: f32) -> f32 {
        let v1 = self.v[0][0];
        let v2 = self.v[0][1];
        let v_raw = x - self.a1 * v1 - self.a2 * v2;
        let v = if v_raw.abs() < f32::MIN_POSITIVE {
            0.0
        } else {
            v_raw
        };
        let y = self.b0 * v + self.b1 * v1 + self.b2 * v2;
        self.v[0][0] = v;
        self.v[0][1] = v1;
        y
    }
}

/// shaping EQ 状态，每个效果节点一份。
#[derive(Clone, Copy, Debug)]
pub struct ShapingEq {
    low: Biquad,
    mid: Biquad,
    mid2: Biquad,
    high: Biquad,
}

impl ShapingEq {
    /// 四级双二阶滤波器的跨样本状态是否全为零。
    #[inline]
    pub(crate) fn is_state_zero(&self) -> bool {
        self.low.is_state_zero()
            && self.mid.is_state_zero()
            && self.mid2.is_state_zero()
            && self.high.is_state_zero()
    }

    /// 构造（四级都是恒等变换）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            low: Biquad::identity(),
            mid: Biquad::identity(),
            mid2: Biquad::identity(),
            high: Biquad::identity(),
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
        if self.low.is_state_zero()
            && self.mid.is_state_zero()
            && self.mid2.is_state_zero()
            && self.high.is_state_zero()
            && left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0)
        {
            return;
        }
        let sample_rate = sanitise_sample_rate(sample_rate);
        for (l, r) in left[..frames].iter_mut().zip(right[..frames].iter_mut()) {
            *l = finite_or_zero(*l);
            *r = finite_or_zero(*r);
        }
        let low_gain = clamp_or(params.low_gain, -18.0, 18.0, 0.0);
        if low_gain != 0.0 || !self.low.is_state_zero() {
            self.low.low_shelf(
                sample_rate,
                clamp_or(params.low_freq, 20.0, 1000.0, 200.0),
                low_gain,
            );
            self.low.process_in_place(left, right, frames);
        }
        let mid_gain = clamp_or(params.mid_gain, -18.0, 18.0, 0.0);
        if mid_gain != 0.0 || !self.mid.is_state_zero() {
            self.mid.peaking(
                sample_rate,
                clamp_or(params.mid_freq, 200.0, 8000.0, 1000.0),
                clamp_or(params.mid_q, 0.3, 6.0, 0.9),
                mid_gain,
            );
            self.mid.process_in_place(left, right, frames);
        }
        let mid2_gain = clamp_or(params.mid2_gain, -18.0, 18.0, 0.0);
        if mid2_gain != 0.0 || !self.mid2.is_state_zero() {
            self.mid2.peaking(
                sample_rate,
                clamp_or(params.mid2_freq, 200.0, 8000.0, 3000.0),
                clamp_or(params.mid2_q, 0.3, 6.0, 0.9),
                mid2_gain,
            );
            self.mid2.process_in_place(left, right, frames);
        }
        let high_gain = clamp_or(params.high_gain, -18.0, 18.0, 0.0);
        if high_gain != 0.0 || !self.high.is_state_zero() {
            self.high.high_shelf(
                sample_rate,
                clamp_or(params.high_freq, 1000.0, 16000.0, 4000.0),
                high_gain,
            );
            self.high.process_in_place(left, right, frames);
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
#[inline]
fn clamp_or(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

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
    /// `the_transient_shaper_is_bit_exact_when_neutral` 钉住）。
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
    /// `process_in_place` 都直接调本函数，⛔ 不复制第二份规则）：两量各钳
    /// −1..1，非有限回落 0。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            attack_amt: clamp_or(self.attack_amt, -1.0, 1.0, 0.0),
            sustain_amt: clamp_or(self.sustain_amt, -1.0, 1.0, 0.0),
        }
    }

    /// 本参数是否**恒等**（两量钳制后皆 0 ⇒ 增益恒为 1、输出逐位等于输入，
    /// 运行态可整级跳过）。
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
/// 130 Hz），因此持续音的纹波在取瞬态之前就没了，shaper 不会变成持续音的失真器。
const RECT_HZ: f32 = 200.0;

/// 快跟随器的转折：它在几毫秒内跟上包络。
const FAST_HZ: f32 = 60.0;

/// 瞬态是"快包络与**它自己**的慢平均之差"。持续音会在几十毫秒内落到零——
/// 一个要一秒才追上来的慢参考会让音符的第一秒被永久抬升，那不是"attack"的意思。
const SLOW_HZ: f32 = 4.0;

/// `attack = 1` 时满量程起音的分贝增益：`attack = 0.5` 因此把起音移动约 3 dB，
/// `attack = -1` 是它的镜像。
const ATTACK_DB: f32 = 8.5;

/// 下降包络的同一件事。探测器在一次 release 上的偏移只有它在一个 onset 上的
/// 约四分之一（快跟随器要沿着慢的那个的尾巴往下走），因此 release 需要大得多的
/// 每单位分贝数，才能让 `sustain = ±0.5` 落进与 `attack = ±0.5` 相同的 ±3 dB 窗口。
/// 两个分支都被 [`MAX_TRANSIENT_GAIN`] 约束，因此最坏情况仍是有限增益。
const SUSTAIN_DB: f32 = 22.0;

/// `log2(10) / 20`：把分贝换算成以 2 为底的幂指数。
const DB_TO_LOG2: f32 = 0.166_096_2;

/// transient shaper 状态，每个效果节点一份。
#[derive(Clone, Copy, Debug)]
pub struct TransientShaper {
    /// 两级整流平滑，每声道一组。
    rect: [[f32; 2]; 2],
    /// 快包络跟随器，每声道一个。
    fast: [f32; 2],
    /// 慢包络跟随器，每声道一个。
    slow: [f32; 2],
}

impl TransientShaper {
    /// 构造（状态归零）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            rect: [[0.0; 2]; 2],
            fast: [0.0; 2],
            slow: [0.0; 2],
        }
    }

    /// 复位到初始状态。
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// 全部内部状态是否为零（零字节静音快速路径条件）。
    #[inline]
    pub(crate) fn is_state_zero(&self) -> bool {
        self.rect[0][0] == 0.0
            && self.rect[0][1] == 0.0
            && self.rect[1][0] == 0.0
            && self.rect[1][1] == 0.0
            && self.fast[0] == 0.0
            && self.fast[1] == 0.0
            && self.slow[0] == 0.0
            && self.slow[1] == 0.0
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
        let rect_coeff = one_pole(RECT_HZ, sample_rate);
        let fast_coeff = one_pole(FAST_HZ, sample_rate);
        let slow_coeff = one_pole(SLOW_HZ, sample_rate);
        // 钳制只有一份：[`TransientParams::sanitised`]。
        let params = params.sanitised();
        let attack = params.attack_amt;
        let sustain = params.sustain_amt;
        let neutral = attack == 0.0 && sustain == 0.0;
        for i in 0..frames {
            let raw = [finite_or_zero(left[i]), finite_or_zero(right[i])];
            let mut wet = [0.0f32; 2];
            for (channel, slot) in wet.iter_mut().enumerate() {
                let r0 = self.rect[channel][0]
                    + rect_coeff * (raw[channel].abs() - self.rect[channel][0]);
                let r0 = if r0.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    r0
                };
                let r1 = self.rect[channel][1] + rect_coeff * (r0 - self.rect[channel][1]);
                let r1 = if r1.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    r1
                };
                let fast = self.fast[channel] + fast_coeff * (r1 - self.fast[channel]);
                let fast = if fast.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    fast
                };
                let slow = self.slow[channel] + slow_coeff * (fast - self.slow[channel]);
                let slow = if slow.abs() < f32::MIN_POSITIVE {
                    0.0
                } else {
                    slow
                };
                self.rect[channel][0] = r0;
                self.rect[channel][1] = r1;
                self.fast[channel] = fast;
                self.slow[channel] = slow;
                let scale = 1.0 / fast.max(slow).max(1e-6);
                let db = if neutral {
                    0.0
                } else if fast > slow {
                    attack * (fast - slow) * scale * ATTACK_DB
                } else {
                    sustain * (fast - slow) * scale * SUSTAIN_DB
                };
                let gain = if db == 0.0 {
                    1.0
                } else {
                    exp2(db * DB_TO_LOG2).clamp(0.0, MAX_TRANSIENT_GAIN)
                };
                *slot = raw[channel] * gain;
            }
            left[i] = wet[0];
            right[i] = wet[1];
        }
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
