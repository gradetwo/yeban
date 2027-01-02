//! 西洋与现代原声乐器耦合声学物理建模引擎（零堆分配、纯 `libm`）。
//!
//! 覆盖原 `MODAL_TIMBRE_LIBRARY` 全部 8 件乐器中的 7 件新建耦合引擎（古筝直接复用 `CoupledGuzhengEngine`）：
//! 1. [`CoupledConcertGrandEngine`]（音乐会大钢琴）：三弦微失谐同音组 + 钢弦色散全通 + 毡槌非线性冲击 + 云杉音板 16 模态耦合 + 制音毡平滑收音；
//! 2. [`CoupledNylonGuitarEngine`]（尼龙古典吉他）：双极化尼龙弦波导 + 玫瑰孔赫姆霍兹 A0/面板 T1-T3 模态箱体 + 指腹/指甲起振；
//! 3. [`CoupledRosewoodMarimbaEngine`]（紫檀马林巴）：拱形底切紫檀木条 `1:4:10` 弯曲模态 + 底部铝管高 Q 共鸣腔 + 毛线槌冲击；
//! 4. [`CoupledRhodesTineEngine`]（Rhodes 电钢琴）：悬臂钢音叉（tine）`1:6.267:17.55` + 音条（tonebar）耦合 + 偏置电磁拾音器非线性磁通饱和；
//! 5. [`CoupledChamberCelloEngine`]（室内乐大提琴）：Helmholtz 粘滑弓弦波导 + 大提琴 F 孔 A0 / B1- / B1+ 云杉枫木共鸣箱；
//! 6. [`CoupledBronzeBellEngine`]（西洋青铜钟）：18 模态欧洲钟小三度泛音列（Hum/Prime/Tierce/Quint/Nominal）+ 双峰慢拍频 + 钟舌撞击；
//! 7. [`CoupledConcertTimpaniEngine`]（音乐会定音鼓）：14 模态圆膜贝塞尔零点 + 铜锅封闭气腔加载谐波列（`1:1.50:1.98:2.44:2.91`）+ 毡槌压降滑音。

use crate::coupled_strings::CoupledMorinKhuurEngine;

const TWO_PI: f32 = core::f32::consts::TAU;
const PI: f32 = core::f32::consts::PI;

// ============================================================================
// 共享基础原语（二阶共振器、峰值均衡、直流阻断、确定性 PRNG）
// ============================================================================

#[derive(Clone, Copy, Debug)]
struct ModalResonator {
    c: f32,
    s: f32,
    b0: f32,
    re: f32,
    im: f32,
    base_w: f32,
    pole_r: f32,
}

impl ModalResonator {
    #[inline]
    fn idle() -> Self {
        Self {
            c: 0.0,
            s: 0.0,
            b0: 0.0,
            re: 0.0,
            im: 0.0,
            base_w: 0.0,
            pole_r: 0.0,
        }
    }

    /// 连续箱体共鸣模式（用于音板/琴箱持续激励）：谐振峰稳态增益 = `gain`。
    #[inline]
    fn configure(&mut self, freq_hz: f32, t60_s: f32, gain: f32, fs: f32) {
        let f = freq_hz.clamp(24.0, fs * 0.44);
        let tau = (t60_s / 6.907_755_4).max(0.004);
        let r = libm::expf(-1.0 / (tau * fs)).clamp(0.0, 0.999_985);
        let w = TWO_PI * (f / fs);
        self.base_w = w;
        self.pole_r = r;
        self.c = r * libm::cosf(w);
        self.s = r * libm::sinf(w);
        self.b0 = gain * (1.0 - r);
    }

    /// 脉冲/敲击模态模式（用于钟/马林巴/电钢音叉/定音鼓）：单位面积脉冲响应峰值精确等于 `gain`，
    /// 无 `1/sin(w)` 高频衰减偏差，且支持长达 ~9.6s 的自然金属/共鸣余韵。
    #[inline]
    fn configure_impulse(&mut self, freq_hz: f32, t60_s: f32, gain: f32, fs: f32) {
        let f = freq_hz.clamp(24.0, fs * 0.44);
        let tau = (t60_s / 6.907_755_4).max(0.004);
        let r = libm::expf(-1.0 / (tau * fs)).clamp(0.0, 0.999_985);
        let w = TWO_PI * (f / fs);
        self.base_w = w;
        self.pole_r = r;
        self.c = r * libm::cosf(w);
        self.s = r * libm::sinf(w);
        self.b0 = gain;
    }

    #[inline]
    fn set_pitch_ratio(&mut self, ratio: f32) {
        if self.pole_r <= 0.0 || self.base_w <= 0.0 {
            return;
        }
        let w = (self.base_w * ratio).clamp(1e-4, core::f32::consts::PI * 0.92);
        self.c = self.pole_r * libm::cosf(w);
        self.s = self.pole_r * libm::sinf(w);
    }

    /// 同音高连续滚奏重击：保留现有相位与动量并施加鼓槌轻阻尼，彻底消除硬归零咔哒声。
    #[inline]
    fn reconfigure_keep_state(
        &mut self,
        freq_hz: f32,
        t60_s: f32,
        gain: f32,
        damp_keep: f32,
        fs: f32,
    ) {
        self.configure_impulse(freq_hz, t60_s, gain, fs);
        self.re *= damp_keep;
        self.im *= damp_keep;
    }

    #[inline]
    fn reset(&mut self) {
        self.re = 0.0;
        self.im = 0.0;
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let re_next = self.c * self.re - self.s * self.im + self.b0 * x;
        let im_next = self.s * self.re + self.c * self.im;
        self.re = if re_next.is_finite() { re_next } else { 0.0 };
        self.im = if im_next.is_finite() { im_next } else { 0.0 };
        self.im
    }
}
/// 计算一阶低通滤波器 `y[n] = a*x[n] + (1-a)*y[n-1]` 在基频 `f0` 处的精确相位延迟（样本数）。
#[inline]
fn onepole_lp_phase_delay(alpha: f32, f0_hz: f32, fs: f32) -> f32 {
    let w = (TWO_PI * f0_hz / fs).max(1e-5);
    let b = (1.0 - alpha).clamp(0.0, 0.999);
    libm::atan2f(b * libm::sinf(w), 1.0 - b * libm::cosf(w)) / w
}

/// 计算一阶色散全通 `y = a*x + x1 - a*y1` 在基频 `f0` 处的精确相位延迟（样本数）。
#[inline]
fn allpass1_phase_delay(a: f32, f0_hz: f32, fs: f32) -> f32 {
    let w = (TWO_PI * f0_hz / fs).max(1e-5);
    1.0 - 2.0 * libm::atan2f(a * libm::sinf(w), 1.0 + a * libm::cosf(w)) / w
}

#[derive(Clone, Copy, Debug)]
struct BiquadPeak {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl BiquadPeak {
    #[inline]
    #[allow(dead_code)]
    fn bypass() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn peaking(freq_hz: f32, q: f32, gain_db: f32, fs: f32) -> Self {
        let f = freq_hz.clamp(25.0, fs * 0.44);
        let a_lin = libm::powf(10.0, gain_db / 40.0);
        let w0 = TWO_PI * (f / fs);
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * q.max(0.35));
        let a0 = 1.0 + alpha / a_lin;
        Self {
            b0: (1.0 + alpha * a_lin) / a0,
            b1: (-2.0 * cos_w0) / a0,
            b2: (1.0 - alpha * a_lin) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha / a_lin) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        if y.is_finite() { y } else { 0.0 }
    }
}

#[derive(Clone, Copy, Debug)]
struct DcBlocker {
    r: f32,
    x1: f32,
    y1: f32,
}

impl DcBlocker {
    #[inline]
    fn new(fc_hz: f32, fs: f32) -> Self {
        let r = (1.0 - TWO_PI * fc_hz / fs.max(8_000.0)).clamp(0.95, 0.9992);
        Self {
            r,
            x1: 0.0,
            y1: 0.0,
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + self.r * self.y1;
        self.x1 = x;
        self.y1 = if y.is_finite() { y } else { 0.0 };
        self.y1
    }
}

#[derive(Clone, Copy, Debug)]
struct XorRng(u32);

impl XorRng {
    #[inline]
    fn new(seed: u32) -> Self {
        Self(seed.max(1))
    }

    #[inline]
    fn next_bipolar(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        ((x >> 9) as f32 * (1.0 / 4_194_304.0)) - 1.0
    }
}

/// 零堆分配环形波导延迟线（三阶 Lagrange 分数延迟）。
#[derive(Clone, Debug)]
struct RingDelay<const N: usize> {
    buf: [f32; N],
    w: usize,
}

impl<const N: usize> RingDelay<N> {
    fn new() -> Self {
        Self {
            buf: [0.0; N],
            w: 0,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.w = 0;
    }

    #[inline]
    fn push(&mut self, v: f32) {
        self.buf[self.w] = if v.is_finite() { v } else { 0.0 };
        self.w += 1;
        if self.w >= N {
            self.w = 0;
        }
    }

    #[inline]
    fn read_cubic(&self, delay_samples: f32) -> f32 {
        let d = delay_samples.clamp(2.0, (N - 4) as f32);
        let di = libm::floorf(d) as usize;
        let frac = d - di as f32;
        let idx = |off: usize| -> usize {
            let back = di + off;
            (self.w + N - (back % N)) % N
        };
        let xm1 = self.buf[idx(0)];
        let x0 = self.buf[idx(1)];
        let x1 = self.buf[idx(2)];
        let x2 = self.buf[idx(3)];
        let c0 = x0;
        let c1 = 0.5 * (x1 - xm1);
        let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
        let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
        ((c3 * frac + c2) * frac + c1) * frac + c0
    }
}

/// 一阶色散全通滤波器（用于模拟钢弦刚度非谐性与音色闪烁）。
#[derive(Clone, Copy, Debug)]
struct Allpass1 {
    a: f32,
    x1: f32,
    y1: f32,
}

impl Allpass1 {
    #[inline]
    fn new(a: f32) -> Self {
        Self {
            a: a.clamp(-0.92, 0.92),
            x1: 0.0,
            y1: 0.0,
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let y = self.a * x + self.x1 - self.a * self.y1;
        self.x1 = x;
        self.y1 = if y.is_finite() { y } else { 0.0 };
        self.y1
    }
}

// ============================================================================
// 1. 音乐会大钢琴（CoupledConcertGrandEngine）
// ============================================================================

/// 音乐会大钢琴可标定物理参数（40 维 HL 标定）。
#[derive(Clone, Copy, Debug)]
pub struct ConcertGrandParams {
    /// 弦组基准环路衰减时间常数缩放（`[0.6, 1.8]`）。
    pub sustain_scale: f32,
    /// 弦环路高频阻尼系数（`[0.03, 0.35]`）。
    pub string_lp_alpha: f32,
    /// 毡槌硬度与亮度（`[0.25, 1.4]`）。
    pub hammer_brightness: f32,
    /// 毡槌敲击木质瞬态增益（`[0.05, 0.8]`）。
    pub hammer_thump: f32,
    /// 云杉音板模态耦合混合比（`[0.10, 0.85]`）。
    pub soundboard_mix: f32,
    /// 钢弦色散全通系数（`[0.0, 0.55]`）。
    pub dispersion: f32,
    /// 输出增益驱动（`[0.6, 3.0]`）。
    pub output_drive: f32,
}

impl Default for ConcertGrandParams {
    fn default() -> Self {
        Self {
            sustain_scale: 1.38,
            string_lp_alpha: 0.78,
            hammer_brightness: 1.08,
            hammer_thump: 0.24,
            soundboard_mix: 0.42,
            dispersion: 0.085,
            output_drive: 2.65,
        }
    }
}

const PIANO_MAX_DELAY: usize = 2048;

#[derive(Clone, Debug)]
struct PianoUnisonSlot {
    lines: [RingDelay<PIANO_MAX_DELAY>; 3],
    lp: [f32; 3],
    disp: [Allpass1; 3],
    delays: [f32; 3],
    pitch_ratio: f32,
    loop_gain: f32,
    lp_alpha: f32,
    hammer_phase: f32,
    hammer_dur: f32,
    hammer_amp: f32,
    hammer_lp: f32,
    damper_env: f32,
    gated: bool,
    active: bool,
    age: u64,
    pan: f32,
}

impl PianoUnisonSlot {
    fn new() -> Self {
        Self {
            lines: [RingDelay::new(), RingDelay::new(), RingDelay::new()],
            lp: [0.0; 3],
            disp: [
                Allpass1::new(0.18),
                Allpass1::new(0.18),
                Allpass1::new(0.18),
            ],
            delays: [180.0; 3],
            pitch_ratio: 1.0,
            loop_gain: 0.996,
            lp_alpha: 0.14,
            hammer_phase: 1.0,
            hammer_dur: 0.004,
            hammer_amp: 0.0,
            hammer_lp: 0.0,
            damper_env: 0.0,
            gated: false,
            active: false,
            age: 0,
            pan: 0.0,
        }
    }

    fn reset(&mut self) {
        for l in &mut self.lines {
            l.reset();
        }
        self.lp = [0.0; 3];
        for d in &mut self.disp {
            d.reset();
        }
        self.hammer_phase = 1.0;
        self.hammer_amp = 0.0;
        self.hammer_lp = 0.0;
        self.damper_env = 0.0;
        self.gated = false;
        self.active = false;
    }

    fn trigger(
        &mut self,
        f0_hz: f32,
        vel: f32,
        fs: f32,
        p: &ConcertGrandParams,
        rng: &mut XorRng,
        age: u64,
    ) {
        let f0 = f0_hz.clamp(27.5, 4186.0);
        let v = vel.clamp(0.05, 1.0);
        self.reset();
        // 三弦微失谐与差异幅值（音乐会大钢琴 ±1.0c 同音组耦合，形成先明后暖两段式衰减）
        let detune = [1.0_f32, 1.000_58, 0.999_46];
        let unison_w = [1.00_f32, 0.92, 0.86];
        // 高音区钢弦色散略大，赋予真实钢琴泛音微张力
        let disp_a =
            (p.dispersion * (0.55 + 0.45 * (f0 / 523.25).clamp(0.3, 1.8))).clamp(0.0, 0.48);
        // 环路低通系数随力度和音高微调（起音清透、延音自然回暖）
        let reg = (f0 / 261.63).clamp(0.25, 8.0);
        self.lp_alpha =
            (p.string_lp_alpha * (0.80 + 0.22 * v) * libm::powf(reg, 0.07)).clamp(0.55, 0.94);
        // 精确补偿一阶低通与一阶色散全通在基频处的相位延迟，保证全音域 ±1.5c 内音准
        for k in 0..3 {
            let fk = f0 * detune[k];
            let lp_pd = onepole_lp_phase_delay(self.lp_alpha, fk, fs);
            let ap_pd = allpass1_phase_delay(disp_a, fk, fs);
            let period = (fs / fk - 1.0 - lp_pd - ap_pd).clamp(4.0, (PIANO_MAX_DELAY - 6) as f32);
            self.delays[k] = period;
            self.disp[k] = Allpass1::new(disp_a);
            // 预注入 1/7 击弦点位移+速度斜率混合波（激出丰富 1–4 kHz 钢弦泛音与真实琴槌颗粒感）
            let n_init = (period as usize).clamp(6, 512);
            let split = ((n_init as f32 * 0.142) as usize).clamp(2, n_init - 2);
            let amp = 0.27 * unison_w[k] * libm::powf(v, 1.30) * p.hammer_brightness;
            let mut init_lp = 0.0_f32;
            let init_a = (0.32 + 0.56 * v * v).clamp(0.28, 0.90);
            for i in 0..n_init {
                let tri = if i < split {
                    i as f32 / split as f32
                } else {
                    (n_init - i) as f32 / (n_init - split) as f32
                };
                // 混合局部速度脉动（抑制 7 次泛音同时大幅补强 2~8 次钢弦泛音）
                let slope = if i < split { 0.42 } else { -0.14 };
                let raw =
                    (tri - 0.5) * 1.55 + slope * (0.45 + 0.55 * v) + 0.015 * v * rng.next_bipolar();
                init_lp += init_a * (raw - init_lp);
                self.lines[k].push(amp * init_lp);
            }
        }
        // 真实钢琴低音余韵长（~6.5s）、高音余韵短（~1.2s）
        let t60 = (4.2 * p.sustain_scale * libm::powf(261.63 / f0, 0.52)).clamp(0.65, 8.5);
        self.loop_gain = libm::powf(0.001, 1.0 / (t60 * f0).max(4.0)).clamp(0.982, 0.9995);

        // 毡槌接触脉宽：强击短促清脆（~0.60ms），弱击宽软温润（~2.8ms）
        self.hammer_dur = ((0.0028 - 0.0020 * v) / libm::powf(reg, 0.15)).clamp(0.00055, 0.0038);
        self.hammer_phase = 0.0;
        self.hammer_amp = 0.96 * libm::powf(v, 1.40) * p.hammer_brightness;
        self.damper_env = 1.0;
        self.gated = true;
        self.active = true;
        self.age = age;
        // 低音偏左、高音偏右的钢琴键盘声像
        self.pan = (libm::log2f(f0 / 261.63) * 0.14).clamp(-0.32, 0.32);
    }

    #[inline]
    fn release(&mut self) {
        self.gated = false;
    }

    #[inline]
    fn tick(&mut self, fs: f32, p: &ConcertGrandParams) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        // 毡槌半正弦接触激励脉冲
        let mut h_pulse = 0.0_f32;
        if self.hammer_phase < 1.0 {
            let s = libm::sinf(PI * self.hammer_phase);
            h_pulse = self.hammer_amp * s * s;
            self.hammer_phase += 1.0 / (self.hammer_dur * fs).max(8.0);
        }
        // 毡槌高通/低通成形（让敲击厚实不尖刺）
        self.hammer_lp += 0.24 * (h_pulse - self.hammer_lp);
        let exc = h_pulse * 0.65 + self.hammer_lp * 0.35;

        // 制音毡平滑收音
        let damp_gain = if self.gated {
            1.0
        } else {
            self.damper_env *= libm::expf(-1.0 / (0.065 * fs));
            if self.damper_env < 1e-4 {
                self.active = false;
                return (0.0, 0.0);
            }
            0.965 + 0.035 * self.damper_env
        };

        let mut s_sum = 0.0_f32;
        for k in 0..3 {
            let raw = self.lines[k].read_cubic(self.delays[k] / self.pitch_ratio);
            self.lp[k] += self.lp_alpha * (raw - self.lp[k]);
            let disp_out = self.disp[k].tick(self.lp[k]);
            let fb = disp_out * self.loop_gain * damp_gain;
            // 仅在弦起振阶段注入毡槌脉宽激励（按击弦点 ~1/7 弦长抑制 7 次刺耳泛音）
            self.lines[k].push((fb + exc * 0.26).clamp(-2.5, 2.5));
            s_sum += disp_out;
        }
        let string_out = s_sum * (1.0 / 3.0) * self.damper_env;
        // 毡槌触弦高通瞬态 + 木质琴键低中频轻叩，确保击弦清晰可辨且不被 DC 阻断吞掉
        let felt_click = (h_pulse - self.hammer_lp) * p.hammer_thump * 0.62;
        let thump = self.hammer_lp * p.hammer_thump * 0.36 + felt_click;
        let total = string_out + thump;
        let l = total * (0.707 - 0.25 * self.pan);
        let r = total * (0.707 + 0.25 * self.pan);
        (l, r)
    }
}

/// 音乐会大钢琴 6 复音耦合引擎（云杉音板 12 模态共振体 + 三弦同音组）。
#[derive(Clone, Debug)]
pub struct CoupledConcertGrandEngine {
    /// 耦合声学参数 `params`。
    pub params: ConcertGrandParams,
    slots: [PianoUnisonSlot; 6],
    board_modes: [ModalResonator; 12],
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    rng: XorRng,
    age_counter: u64,
    fs: f32,
}

impl CoupledConcertGrandEngine {
    /// 实时/离线连续弯音倍率（零堆分配）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        let r = if ratio.is_finite() {
            ratio.clamp(0.25, 4.0)
        } else {
            1.0
        };
        for s in &mut self.slots {
            s.pitch_ratio = r;
        }
    }

    /// 构造音乐会大钢琴耦合物理引擎。
    pub fn new(sample_rate: f32) -> Self {
        let fs = sample_rate.max(8_000.0);
        let mut board_modes = [ModalResonator::idle(); 12];
        // 云杉音板与铸铁架典型共振模态（Hz, T60_s, gain）
        let specs: [(f32, f32, f32); 12] = [
            (92.0, 0.22, 0.22),
            (142.0, 0.20, 0.26),
            (215.0, 0.18, 0.28),
            (310.0, 0.16, 0.24),
            (465.0, 0.14, 0.22),
            (690.0, 0.12, 0.20),
            (980.0, 0.10, 0.18),
            (1380.0, 0.085, 0.15),
            (1920.0, 0.070, 0.12),
            (2650.0, 0.055, 0.09),
            (3550.0, 0.042, 0.06),
            (4700.0, 0.032, 0.04),
        ];
        for (m, &(f, t60, g)) in board_modes.iter_mut().zip(specs.iter()) {
            m.configure(f, t60, g, fs);
        }
        Self {
            params: ConcertGrandParams::default(),
            slots: core::array::from_fn(|_| PianoUnisonSlot::new()),
            board_modes,
            dc_l: DcBlocker::new(22.0, fs),
            dc_r: DcBlocker::new(22.0, fs),
            rng: XorRng::new(0x5049_414E),
            age_counter: 0,
            fs,
        }
    }

    /// 清空引擎内部延迟线与滤波器状态。
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.reset();
        }
        for m in &mut self.board_modes {
            m.reset();
        }
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 按 40 维 HL 标定倍率缩放核心声学参数。
    pub fn set_hl_scales(&mut self, s0: f32, s1: f32, s2: f32, s3: f32, s4: f32, s5: f32) {
        let base = ConcertGrandParams::default();
        self.params.sustain_scale = (base.sustain_scale * s0).clamp(0.55, 1.85);
        self.params.string_lp_alpha = (base.string_lp_alpha * s1).clamp(0.55, 0.94);
        self.params.hammer_brightness = (base.hammer_brightness * s2).clamp(0.28, 1.45);
        self.params.hammer_thump = (base.hammer_thump * s3).clamp(0.05, 0.75);
        self.params.soundboard_mix = (base.soundboard_mix * s4).clamp(0.10, 0.80);
        self.params.output_drive = (base.output_drive * s5).clamp(0.65, 4.0);
    }

    /// 触发音符激励。
    pub fn note_on(&mut self, f0_hz: f32, velocity: f32) {
        self.age_counter += 1;
        let slot_idx = self
            .slots
            .iter()
            .position(|s| !s.active)
            .unwrap_or_else(|| {
                self.slots
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, s)| s.age)
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });
        self.slots[slot_idx].trigger(
            f0_hz,
            velocity,
            self.fs,
            &self.params,
            &mut self.rng,
            self.age_counter,
        );
    }

    /// 释放所有激活声部的制音器。
    pub fn note_off_all(&mut self) {
        for s in &mut self.slots {
            s.release();
        }
    }

    /// 步进渲染单帧立体声样本。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut dry_l = 0.0_f32;
        let mut dry_r = 0.0_f32;
        for s in &mut self.slots {
            let (sl, sr) = s.tick(self.fs, &self.params);
            dry_l += sl;
            dry_r += sr;
        }
        let mono = 0.5 * (dry_l + dry_r);
        let mut board_l = 0.0_f32;
        let mut board_r = 0.0_f32;
        for (i, m) in self.board_modes.iter_mut().enumerate() {
            let y = m.tick(mono);
            if i % 2 == 0 {
                board_l += y;
                board_r += y * 0.72;
            } else {
                board_l += y * 0.72;
                board_r += y;
            }
        }
        let bm = self.params.soundboard_mix;
        let drv = self.params.output_drive;
        let l = libm::tanhf(((1.0 - 0.35 * bm) * dry_l + bm * board_l) * drv) * 0.88;
        let r = libm::tanhf(((1.0 - 0.35 * bm) * dry_r + bm * board_r) * drv) * 0.88;
        (self.dc_l.tick(l), self.dc_r.tick(r))
    }
}

// ============================================================================
// 2. 尼龙古典吉他（CoupledNylonGuitarEngine）
// ============================================================================

/// 尼龙古典吉他可标定物理参数。
#[derive(Clone, Copy, Debug)]
pub struct NylonGuitarParams {
    /// 耦合声学参数 `sustain_scale`。
    pub sustain_scale: f32,
    /// 耦合声学参数 `nylon_lp_alpha`。
    pub nylon_lp_alpha: f32,
    /// 耦合声学参数 `pluck_pos`。
    pub pluck_pos: f32,
    /// 耦合声学参数 `body_mix`。
    pub body_mix: f32,
    /// 耦合声学参数 `air_cavity_gain`。
    pub air_cavity_gain: f32,
    /// 耦合声学参数 `output_drive`。
    pub output_drive: f32,
}

impl Default for NylonGuitarParams {
    fn default() -> Self {
        Self {
            sustain_scale: 1.55,
            nylon_lp_alpha: 0.80,
            pluck_pos: 0.155,
            body_mix: 0.44,
            air_cavity_gain: 0.42,
            output_drive: 1.95,
        }
    }
}

const GUITAR_MAX_DELAY: usize = 1024;

#[derive(Clone, Debug)]
struct NylonStringSlot {
    v_line: RingDelay<GUITAR_MAX_DELAY>,
    h_line: RingDelay<GUITAR_MAX_DELAY>,
    v_lp: f32,
    h_lp: f32,
    delay: f32,
    pitch_ratio: f32,
    loop_gain_v: f32,
    loop_gain_h: f32,
    lp_alpha: f32,
    active: bool,
    age: u64,
}

impl NylonStringSlot {
    fn new() -> Self {
        Self {
            v_line: RingDelay::new(),
            h_line: RingDelay::new(),
            v_lp: 0.0,
            h_lp: 0.0,
            delay: 200.0,
            pitch_ratio: 1.0,
            loop_gain_v: 0.994,
            loop_gain_h: 0.996,
            lp_alpha: 0.17,
            active: false,
            age: 0,
        }
    }

    fn reset(&mut self) {
        self.v_line.reset();
        self.h_line.reset();
        self.v_lp = 0.0;
        self.h_lp = 0.0;
        self.active = false;
    }

    fn pluck(
        &mut self,
        f0_hz: f32,
        vel: f32,
        fs: f32,
        p: &NylonGuitarParams,
        rng: &mut XorRng,
        age: u64,
    ) {
        let f0 = f0_hz.clamp(73.4, 1480.0);
        let v = vel.clamp(0.06, 1.0);
        self.reset();
        self.lp_alpha = (p.nylon_lp_alpha * (0.78 + 0.24 * v)).clamp(0.45, 0.88);
        let lp_pd = onepole_lp_phase_delay(self.lp_alpha, f0, fs);
        let period = (fs / f0 - 1.0 - lp_pd).clamp(6.0, (GUITAR_MAX_DELAY - 6) as f32);
        self.delay = period;
        let n_p = (period as usize).clamp(8, GUITAR_MAX_DELAY - 8);
        // 指腹/指甲三角拨弦位移波形（按 pluck_pos 形成真实梳状频谱）
        let split = ((n_p as f32 * p.pluck_pos.clamp(0.10, 0.40)) as usize).clamp(2, n_p - 2);
        let amp = 0.36 * libm::powf(v, 1.22);
        let mut lp_init = 0.0_f32;
        let init_a = (0.30 + 0.52 * v).clamp(0.24, 0.84);
        for i in 0..n_p {
            let tri = if i < split {
                i as f32 / split as f32
            } else {
                (n_p - i) as f32 / (n_p - split) as f32
            };
            // 尼龙弦指腹+指甲复合拨弦波：保留云杉面板所需的 1–3 kHz 清晰泛音光泽
            let nail_slope = if i < split { 0.30 } else { -0.09 };
            let raw =
                (tri - 0.5) * 1.65 + nail_slope * (0.4 + 0.6 * v) + 0.016 * v * rng.next_bipolar();
            lp_init += init_a * (raw - lp_init);
            self.v_line.push(amp * lp_init);
            self.h_line.push(amp * 0.52 * lp_init);
        }
        let t60_v = (2.6 * p.sustain_scale * libm::powf(196.0 / f0, 0.45)).clamp(0.85, 5.5);
        let t60_h = t60_v * 1.48;
        self.loop_gain_v = libm::powf(0.001, 1.0 / (t60_v * f0).max(4.0)).clamp(0.975, 0.9993);
        self.loop_gain_h = libm::powf(0.001, 1.0 / (t60_h * f0).max(4.0)).clamp(0.982, 0.9996);
        self.active = true;
        self.age = age;
    }

    #[inline]
    fn tick(&mut self) -> f32 {
        if !self.active {
            return 0.0;
        }
        let d_eff = self.delay / self.pitch_ratio;
        let rv = self.v_line.read_cubic(d_eff);
        let rh = self.h_line.read_cubic(d_eff * 1.000_35);
        self.v_lp += self.lp_alpha * (rv - self.v_lp);
        self.h_lp += (self.lp_alpha * 0.72) * (rh - self.h_lp);
        // 垂直与水平偏振通过琴码弱耦合，形成古典吉他两段式包络（先明后暖）
        let next_v = (self.v_lp * self.loop_gain_v + 0.0018 * self.h_lp).clamp(-2.5, 2.5);
        let next_h = (self.h_lp * self.loop_gain_h - 0.0012 * self.v_lp).clamp(-2.5, 2.5);
        self.v_line.push(next_v);
        self.h_line.push(next_h);
        0.74 * self.v_lp + 0.36 * self.h_lp
    }
}

/// 尼龙古典吉他 6 复音耦合引擎（云杉面板 + 玫瑰木背板 + 音孔赫姆霍兹 A0 共鸣腔）。
#[derive(Clone, Debug)]
pub struct CoupledNylonGuitarEngine {
    /// 耦合声学参数 `params`。
    pub params: NylonGuitarParams,
    slots: [NylonStringSlot; 6],
    body_modes: [ModalResonator; 10],
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    rng: XorRng,
    age_counter: u64,
    fs: f32,
}

impl CoupledNylonGuitarEngine {
    /// 实时/离线连续弯音倍率（零堆分配）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        let r = if ratio.is_finite() {
            ratio.clamp(0.25, 4.0)
        } else {
            1.0
        };
        for s in &mut self.slots {
            s.pitch_ratio = r;
        }
    }

    /// 构造耦合物理建模引擎实例。
    pub fn new(sample_rate: f32) -> Self {
        let fs = sample_rate.max(8_000.0);
        let mut body_modes = [ModalResonator::idle(); 10];
        // 古典吉他标志性模态：A0 音孔空气腔 (~98 Hz)、T1 面板主峰 (~195 Hz)、T2 (~390 Hz)、T3 (~540 Hz) 等
        let specs: [(f32, f32, f32); 10] = [
            (98.0, 0.14, 0.44),
            (196.0, 0.13, 0.38),
            (285.0, 0.10, 0.24),
            (395.0, 0.095, 0.26),
            (545.0, 0.085, 0.22),
            (760.0, 0.070, 0.18),
            (1120.0, 0.055, 0.15),
            (1680.0, 0.045, 0.11),
            (2420.0, 0.036, 0.08),
            (3450.0, 0.028, 0.05),
        ];
        for (m, &(f, t60, g)) in body_modes.iter_mut().zip(specs.iter()) {
            m.configure(f, t60, g, fs);
        }
        Self {
            params: NylonGuitarParams::default(),
            slots: core::array::from_fn(|_| NylonStringSlot::new()),
            body_modes,
            dc_l: DcBlocker::new(26.0, fs),
            dc_r: DcBlocker::new(26.0, fs),
            rng: XorRng::new(0x4E59_4C4E),
            age_counter: 0,
            fs,
        }
    }

    /// 清空引擎内部延迟线与滤波器状态。
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.reset();
        }
        for m in &mut self.body_modes {
            m.reset();
        }
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 按 40 维 HL 标定倍率缩放核心声学参数。
    pub fn set_hl_scales(&mut self, s0: f32, s1: f32, s2: f32, s3: f32, s4: f32, s5: f32) {
        let base = NylonGuitarParams::default();
        self.params.sustain_scale = (base.sustain_scale * s0).clamp(0.55, 1.80);
        self.params.nylon_lp_alpha = (base.nylon_lp_alpha * s1).clamp(0.42, 0.88);
        self.params.pluck_pos = (base.pluck_pos * s2).clamp(0.11, 0.36);
        self.params.body_mix = (base.body_mix * s3).clamp(0.15, 0.85);
        self.params.air_cavity_gain = (base.air_cavity_gain * s4).clamp(0.10, 0.95);
        self.params.output_drive = (base.output_drive * s5).clamp(0.70, 2.8);
    }

    /// 触发拨弦激励。
    pub fn pluck(&mut self, f0_hz: f32, velocity: f32) {
        self.age_counter += 1;
        let idx = self
            .slots
            .iter()
            .position(|s| !s.active)
            .unwrap_or_else(|| {
                self.slots
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, s)| s.age)
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });
        self.slots[idx].pluck(
            f0_hz,
            velocity,
            self.fs,
            &self.params,
            &mut self.rng,
            self.age_counter,
        );
    }

    /// 步进渲染单帧立体声样本。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut dry = 0.0_f32;
        for s in &mut self.slots {
            dry += s.tick();
        }
        let a0 = self.body_modes[0].tick(dry) * self.params.air_cavity_gain;
        let mut body_l = a0;
        let mut body_r = a0 * 0.92;
        for (i, m) in self.body_modes[1..].iter_mut().enumerate() {
            let y = m.tick(dry);
            if i % 2 == 0 {
                body_l += y;
                body_r += y * 0.78;
            } else {
                body_l += y * 0.78;
                body_r += y;
            }
        }
        let bm = self.params.body_mix;
        let drv = self.params.output_drive;
        let l = libm::tanhf(((1.0 - 0.30 * bm) * dry + bm * body_l) * drv) * 0.88;
        let r = libm::tanhf(((1.0 - 0.30 * bm) * dry + bm * body_r) * drv) * 0.88;
        (self.dc_l.tick(l), self.dc_r.tick(r))
    }
}

// ============================================================================
// 3. 紫檀马林巴（CoupledRosewoodMarimbaEngine）
// ============================================================================

/// 紫檀马林巴可标定物理参数。
#[derive(Clone, Copy, Debug)]
pub struct RosewoodMarimbaParams {
    /// 耦合声学参数 `base_t60_s`。
    pub base_t60_s: f32,
    /// 耦合声学参数 `tube_resonator_gain`。
    pub tube_resonator_gain: f32,
    /// 耦合声学参数 `overtone_gain`。
    pub overtone_gain: f32,
    /// 耦合声学参数 `yarn_mallet_gain`。
    pub yarn_mallet_gain: f32,
    /// 耦合声学参数 `out_lp_alpha`。
    pub out_lp_alpha: f32,
    /// 耦合声学参数 `output_drive`。
    pub output_drive: f32,
}

impl Default for RosewoodMarimbaParams {
    fn default() -> Self {
        Self {
            base_t60_s: 0.94,
            tube_resonator_gain: 0.52,
            overtone_gain: 0.82,
            yarn_mallet_gain: 0.24,
            out_lp_alpha: 0.88,
            output_drive: 1.52,
        }
    }
}

#[derive(Clone, Debug)]
struct MarimbaBarSlot {
    modes: [ModalResonator; 8],
    tube: ModalResonator,
    mallet_phase: f32,
    mallet_dur: f32,
    mallet_amp: f32,
    age: u64,
    pan: f32,
}

impl MarimbaBarSlot {
    fn new() -> Self {
        Self {
            modes: [ModalResonator::idle(); 8],
            tube: ModalResonator::idle(),
            mallet_phase: 1.0,
            mallet_dur: 0.005,
            mallet_amp: 0.0,
            age: 0,
            pan: 0.0,
        }
    }

    fn reset(&mut self) {
        for m in &mut self.modes {
            m.reset();
        }
        self.tube.reset();
        self.mallet_phase = 1.0;
        self.mallet_amp = 0.0;
    }

    fn strike(&mut self, f0_hz: f32, vel: f32, fs: f32, p: &RosewoodMarimbaParams, age: u64) {
        let f0 = f0_hz.clamp(65.4, 2093.0);
        let v = vel.clamp(0.05, 1.0);
        self.reset();
        // 洪都拉斯紫檀拱形底切音条经典调音比：1.000 : 4.000 : 10.000 + 扭转木韵泛音
        let ratios: [(f32, f32, f32); 8] = [
            (1.000, 1.00, 0.58),
            (3.998, 0.17, 0.92 * p.overtone_gain),
            (9.985, 0.05, 0.42 * p.overtone_gain),
            (2.008, 0.16, 0.12 * p.overtone_gain),
            (5.420, 0.06, 0.16 * p.overtone_gain),
            (6.850, 0.045, 0.12 * p.overtone_gain),
            (12.60, 0.03, 0.08 * p.overtone_gain),
            (15.80, 0.02, 0.05 * p.overtone_gain),
        ];
        let reg_t60 = (p.base_t60_s * libm::powf(261.63 / f0, 0.38)).clamp(0.28, 2.1);
        let v_hi = 0.28 + 0.72 * v * v;
        for (i, &(r, d_scale, g)) in ratios.iter().enumerate() {
            let fm = f0 * r;
            if fm < fs * 0.43 {
                let g_eff = if i == 0 { g } else { g * v_hi };
                self.modes[i].configure_impulse(fm, (reg_t60 * d_scale).max(0.020), g_eff, fs);
            } else {
                self.modes[i] = ModalResonator::idle();
            }
        }
        // 底部铝管共鸣腔：精准对准基频 f0，赋予马林巴温润圆浑的空气腹腔感
        self.tube.configure_impulse(
            f0,
            (reg_t60 * 1.25).clamp(0.35, 2.4),
            p.tube_resonator_gain * 0.42,
            fs,
        );

        // 紫檀木条接触脉宽：短促木质瞬态（弱击 ~1.5ms，强击 ~0.48ms），确保 4x/10x 紫檀泛音真实起振
        self.mallet_dur = (0.0015 - 0.0010 * v).clamp(0.00042, 0.0018);
        self.mallet_phase = 0.0;
        self.mallet_amp = 0.92 * libm::powf(v, 1.55);
        self.age = age;
        self.pan = (libm::log2f(f0 / 330.0) * 0.16).clamp(-0.34, 0.34);
    }

    #[inline]
    fn tick(&mut self, fs: f32, p: &RosewoodMarimbaParams) -> (f32, f32) {
        let mut exc = 0.0_f32;
        let mut wood_click = 0.0_f32;
        if self.mallet_phase < 1.0 {
            let n_samp = (self.mallet_dur * fs).max(6.0);
            let s = libm::sinf(PI * self.mallet_phase);
            // 归一化脉冲面积，使不同脉宽下基频激励幅值一致
            exc = self.mallet_amp * (s * s) * (2.0 / n_samp);
            // 叠加极短促木芯接触脉冲（前 22% 接触窗），确保 4x/10x 紫檀音条木韵瞬态真实起振
            if self.mallet_phase < 0.22 {
                let sc = libm::sinf(PI * (self.mallet_phase / 0.22));
                wood_click = self.mallet_amp * (sc * sc) * (1.2 / (0.22 * n_samp));
            }
            self.mallet_phase += 1.0 / n_samp;
        }
        let mut bar_sum = 0.0_f32;
        for (i, m) in self.modes.iter_mut().enumerate() {
            let e = if i == 0 {
                exc
            } else {
                exc * 0.65 + wood_click * 0.55
            };
            bar_sum += m.tick(e);
        }
        let tube_y = self.tube.tick(exc);
        let thump = exc * p.yarn_mallet_gain * 1.6;
        let out = bar_sum + tube_y + thump;
        (
            out * (0.707 - 0.25 * self.pan),
            out * (0.707 + 0.25 * self.pan),
        )
    }
}

/// 紫檀马林巴 6 复音耦合引擎。
#[derive(Clone, Debug)]
pub struct CoupledRosewoodMarimbaEngine {
    /// 耦合声学参数 `params`。
    pub params: RosewoodMarimbaParams,
    slots: [MarimbaBarSlot; 6],
    lp_l: f32,
    lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    age_counter: u64,
    fs: f32,
}

impl CoupledRosewoodMarimbaEngine {
    /// 实时/离线连续弯音倍率（零堆分配）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        let r = if ratio.is_finite() {
            ratio.clamp(0.25, 4.0)
        } else {
            1.0
        };
        for s in &mut self.slots {
            for m in &mut s.modes {
                m.set_pitch_ratio(r);
            }
            s.tube.set_pitch_ratio(r);
        }
    }

    /// 构造耦合物理建模引擎实例。
    pub fn new(sample_rate: f32) -> Self {
        let fs = sample_rate.max(8_000.0);
        Self {
            params: RosewoodMarimbaParams::default(),
            slots: core::array::from_fn(|_| MarimbaBarSlot::new()),
            lp_l: 0.0,
            lp_r: 0.0,
            dc_l: DcBlocker::new(24.0, fs),
            dc_r: DcBlocker::new(24.0, fs),
            age_counter: 0,
            fs,
        }
    }

    /// 清空引擎内部延迟线与滤波器状态。
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.reset();
        }
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 按 40 维 HL 标定倍率缩放核心声学参数。
    pub fn set_hl_scales(&mut self, s0: f32, s1: f32, s2: f32, s3: f32, s4: f32, s5: f32) {
        let base = RosewoodMarimbaParams::default();
        self.params.base_t60_s = (base.base_t60_s * s0).clamp(0.28, 1.65);
        self.params.tube_resonator_gain = (base.tube_resonator_gain * s1).clamp(0.20, 1.35);
        self.params.overtone_gain = (base.overtone_gain * s2).clamp(0.10, 0.95);
        self.params.yarn_mallet_gain = (base.yarn_mallet_gain * s3).clamp(0.10, 1.0);
        self.params.out_lp_alpha = (base.out_lp_alpha * s4).clamp(0.45, 0.96);
        self.params.output_drive = (base.output_drive * s5).clamp(0.75, 3.2);
    }

    /// 触发敲击激励。
    pub fn strike(&mut self, f0_hz: f32, velocity: f32) {
        self.age_counter += 1;
        let idx = self
            .slots
            .iter()
            .enumerate()
            .min_by_key(|(_, s)| s.age)
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.slots[idx].strike(f0_hz, velocity, self.fs, &self.params, self.age_counter);
    }

    /// 步进渲染单帧立体声样本。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut sl = 0.0_f32;
        let mut sr = 0.0_f32;
        for s in &mut self.slots {
            let (l, r) = s.tick(self.fs, &self.params);
            sl += l;
            sr += r;
        }
        let a = self.params.out_lp_alpha;
        self.lp_l += a * (sl - self.lp_l);
        self.lp_r += a * (sr - self.lp_r);
        let drv = self.params.output_drive;
        let l = libm::tanhf(self.lp_l * drv) * 0.88;
        let r = libm::tanhf(self.lp_r * drv) * 0.88;
        (self.dc_l.tick(l), self.dc_r.tick(r))
    }
}

// ============================================================================
// 4. Rhodes 电钢琴（CoupledRhodesTineEngine）
// ============================================================================

/// Rhodes 电钢琴可标定物理参数。
#[derive(Clone, Copy, Debug)]
pub struct RhodesTineParams {
    /// 耦合声学参数 `sustain_t60_s`。
    pub sustain_t60_s: f32,
    /// 耦合声学参数 `bell_tine_gain`。
    pub bell_tine_gain: f32,
    /// 耦合声学参数 `pickup_bark`。
    pub pickup_bark: f32,
    /// 耦合声学参数 `pickup_asym`。
    pub pickup_asym: f32,
    /// 耦合声学参数 `warm_lp_alpha`。
    pub warm_lp_alpha: f32,
    /// 耦合声学参数 `output_drive`。
    pub output_drive: f32,
}

impl Default for RhodesTineParams {
    fn default() -> Self {
        Self {
            sustain_t60_s: 3.9,
            bell_tine_gain: 0.38,
            pickup_bark: 1.85,
            pickup_asym: 0.26,
            warm_lp_alpha: 0.80,
            output_drive: 1.15,
        }
    }
}

#[derive(Clone, Debug)]
struct RhodesVoiceSlot {
    /// 音条基频主振子（长余韵温润主体）
    tonebar: ModalResonator,
    /// 音叉钢丝高阶悬臂梁模态（6.267x 与 17.55x 钟声瞬态，随力度爆发后快速衰减）
    tine_bell1: ModalResonator,
    tine_bell2: ModalResonator,
    /// 2 次与 3 次磁通耦合泛音
    harm2: ModalResonator,
    harm3: ModalResonator,
    hammer_phase: f32,
    hammer_dur: f32,
    hammer_amp: f32,
    vel: f32,
    damper_env: f32,
    gated: bool,
    active: bool,
    age: u64,
    pan: f32,
}

impl RhodesVoiceSlot {
    fn new() -> Self {
        Self {
            tonebar: ModalResonator::idle(),
            tine_bell1: ModalResonator::idle(),
            tine_bell2: ModalResonator::idle(),
            harm2: ModalResonator::idle(),
            harm3: ModalResonator::idle(),
            hammer_phase: 1.0,
            hammer_dur: 0.004,
            hammer_amp: 0.0,
            vel: 0.0,
            damper_env: 0.0,
            gated: false,
            active: false,
            age: 0,
            pan: 0.0,
        }
    }

    fn reset(&mut self) {
        self.tonebar.reset();
        self.tine_bell1.reset();
        self.tine_bell2.reset();
        self.harm2.reset();
        self.harm3.reset();
        self.hammer_phase = 1.0;
        self.hammer_amp = 0.0;
        self.damper_env = 0.0;
        self.gated = false;
        self.active = false;
    }

    fn trigger(&mut self, f0_hz: f32, vel: f32, fs: f32, p: &RhodesTineParams, age: u64) {
        let f0 = f0_hz.clamp(41.2, 2093.0);
        let v = vel.clamp(0.05, 1.0);
        self.reset();
        let t60 = (p.sustain_t60_s * libm::powf(261.63 / f0, 0.34)).clamp(1.2, 6.2);
        self.tonebar.configure_impulse(f0, t60, 0.52, fs);
        // 悬臂钢音叉经典第一/第二泛音比 ~6.267 / ~14.20（标志性玻璃铃声瞬态）
        let f_bell1 = (f0 * 6.267).min(fs * 0.40);
        let f_bell2 = (f0 * 14.20).min(fs * 0.42);
        let bell_v = 0.28 + 0.72 * libm::powf(v, 1.45);
        self.tine_bell1.configure_impulse(
            f_bell1,
            (0.28 * libm::powf(261.63 / f0, 0.22)).clamp(0.08, 0.42),
            p.bell_tine_gain * 0.48 * bell_v,
            fs,
        );
        self.tine_bell2
            .configure_impulse(f_bell2, 0.10, p.bell_tine_gain * 0.18 * bell_v * v, fs);
        self.harm2.configure_impulse(
            (f0 * 2.001).min(fs * 0.42),
            t60 * 0.58,
            0.19 * (0.30 + 0.70 * v),
            fs,
        );
        self.harm3
            .configure_impulse((f0 * 3.002).min(fs * 0.42), t60 * 0.38, 0.11 * v * v, fs);

        // 短促橡胶槌击音叉脉宽（~0.42..1.35ms），兼顾温润基频与清脆 6.27x 钟铃泛音
        self.hammer_dur = (0.00135 - 0.00090 * v).clamp(0.00038, 0.0016);
        self.hammer_phase = 0.0;
        self.hammer_amp = 0.92 * libm::powf(v, 1.30);
        self.vel = v;
        self.damper_env = 1.0;
        self.gated = true;
        self.active = true;
        self.age = age;
        self.pan = (libm::log2f(f0 / 261.63) * 0.12).clamp(-0.28, 0.28);
    }

    #[inline]
    fn release(&mut self) {
        self.gated = false;
    }

    #[inline]
    fn tick(&mut self, fs: f32, p: &RhodesTineParams) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        let mut exc = 0.0_f32;
        if self.hammer_phase < 1.0 {
            let n_samp = (self.hammer_dur * fs).max(6.0);
            let s = libm::sinf(PI * self.hammer_phase);
            exc = self.hammer_amp * (s * s) * (2.0 / n_samp);
            self.hammer_phase += 1.0 / n_samp;
        }
        if !self.gated {
            self.damper_env *= libm::expf(-1.0 / (0.055 * fs));
            if self.damper_env < 1e-4 {
                self.active = false;
                return (0.0, 0.0);
            }
        }
        let fund = self.tonebar.tick(exc);
        let h2 = self.harm2.tick(exc);
        let h3 = self.harm3.tick(exc);
        let bell = self.tine_bell1.tick(exc) + self.tine_bell2.tick(exc);
        // 偏置电磁拾音器非线性磁通曲线：弱奏纯净如钟，强奏产生温暖 Rhodes "bark" 偶奇次泛音
        let raw = fund + h2 + h3;
        let bark_drv = 1.05 + p.pickup_bark * self.vel * self.vel;
        let asym = p.pickup_asym * self.vel;
        let pickup = (libm::tanhf(bark_drv * (raw + asym)) - libm::tanhf(bark_drv * asym))
            / libm::powf(bark_drv, 0.60);
        let out = (pickup + bell * 0.92) * self.damper_env;
        (
            out * (0.707 - 0.22 * self.pan),
            out * (0.707 + 0.22 * self.pan),
        )
    }
}

/// Rhodes 电钢琴 6 复音耦合引擎。
#[derive(Clone, Debug)]
pub struct CoupledRhodesTineEngine {
    /// 耦合声学参数 `params`。
    pub params: RhodesTineParams,
    slots: [RhodesVoiceSlot; 6],
    lp_l: f32,
    lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    age_counter: u64,
    fs: f32,
}

impl CoupledRhodesTineEngine {
    /// 实时/离线连续弯音倍率（零堆分配）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        let r = if ratio.is_finite() {
            ratio.clamp(0.25, 4.0)
        } else {
            1.0
        };
        for s in &mut self.slots {
            s.tonebar.set_pitch_ratio(r);
            s.tine_bell1.set_pitch_ratio(r);
            s.tine_bell2.set_pitch_ratio(r);
            s.harm2.set_pitch_ratio(r);
            s.harm3.set_pitch_ratio(r);
        }
    }

    /// 构造耦合物理建模引擎实例。
    pub fn new(sample_rate: f32) -> Self {
        let fs = sample_rate.max(8_000.0);
        Self {
            params: RhodesTineParams::default(),
            slots: core::array::from_fn(|_| RhodesVoiceSlot::new()),
            lp_l: 0.0,
            lp_r: 0.0,
            dc_l: DcBlocker::new(22.0, fs),
            dc_r: DcBlocker::new(22.0, fs),
            age_counter: 0,
            fs,
        }
    }

    /// 清空引擎内部延迟线与滤波器状态。
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.reset();
        }
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 按 40 维 HL 标定倍率缩放核心声学参数。
    pub fn set_hl_scales(&mut self, s0: f32, s1: f32, s2: f32, s3: f32, s4: f32, s5: f32) {
        let base = RhodesTineParams::default();
        self.params.sustain_t60_s = (base.sustain_t60_s * s0).clamp(1.2, 5.5);
        self.params.bell_tine_gain = (base.bell_tine_gain * s1).clamp(0.12, 1.15);
        self.params.pickup_bark = (base.pickup_bark * s2).clamp(0.45, 3.2);
        self.params.pickup_asym = (base.pickup_asym * s3).clamp(0.05, 0.55);
        self.params.warm_lp_alpha = (base.warm_lp_alpha * s4).clamp(0.45, 0.95);
        self.params.output_drive = (base.output_drive * s5).clamp(0.70, 2.8);
    }

    /// 触发音符激励。
    pub fn note_on(&mut self, f0_hz: f32, velocity: f32) {
        self.age_counter += 1;
        let idx = self
            .slots
            .iter()
            .position(|s| !s.active)
            .unwrap_or_else(|| {
                self.slots
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, s)| s.age)
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });
        self.slots[idx].trigger(f0_hz, velocity, self.fs, &self.params, self.age_counter);
    }

    /// 释放所有激活声部的制音器。
    pub fn note_off_all(&mut self) {
        for s in &mut self.slots {
            s.release();
        }
    }

    /// 步进渲染单帧立体声样本。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut sl = 0.0_f32;
        let mut sr = 0.0_f32;
        for s in &mut self.slots {
            let (l, r) = s.tick(self.fs, &self.params);
            sl += l;
            sr += r;
        }
        let a = self.params.warm_lp_alpha;
        self.lp_l += a * (sl - self.lp_l);
        self.lp_r += a * (sr - self.lp_r);
        let drv = self.params.output_drive;
        let l = libm::tanhf(self.lp_l * drv) * 0.88;
        let r = libm::tanhf(self.lp_r * drv) * 0.88;
        (self.dc_l.tick(l), self.dc_r.tick(r))
    }
}

// ============================================================================
// 5. 室内乐大提琴（CoupledChamberCelloEngine）
// ============================================================================

/// 室内乐大提琴耦合引擎（复用 Helmholtz 粘滑弓弦波导 + 大提琴 A0/B1-/B1+/琴码峰声学箱体）。
#[derive(Clone)]
pub struct CoupledChamberCelloEngine {
    core: CoupledMorinKhuurEngine,
    /// 大提琴 F 孔空气腔 A0 (~65 Hz) + 主木共振 B1- (~135 Hz) / B1+ (~185 Hz) + 琴码歌唱峰 (~1.15 kHz)
    eq_a0_l: BiquadPeak,
    eq_a0_r: BiquadPeak,
    eq_b1_l: BiquadPeak,
    eq_b1_r: BiquadPeak,
    eq_bridge_l: BiquadPeak,
    eq_bridge_r: BiquadPeak,
    eq_air_l: BiquadPeak,
    eq_air_r: BiquadPeak,
    silk_lp_l: f32,
    silk_lp_r: f32,
    cur_f0_hz: f32,
    pitch_ratio: f32,
    cur_bow_vel: f32,
    cur_bow_force: f32,
    cur_vib_depth_semi: f32,
    vib_rate_hz: f32,
    vib_delay_s: f32,
    phrase_age_s: f32,
    human_rng: u32,
    output_gain: f32,
    fs: f32,
}

impl core::fmt::Debug for CoupledChamberCelloEngine {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CoupledChamberCelloEngine")
            .field("output_gain", &self.output_gain)
            .finish()
    }
}

impl CoupledChamberCelloEngine {
    /// 构造耦合物理建模引擎实例。
    pub fn new(sample_rate: f32) -> Self {
        let fs = sample_rate.max(8_000.0);
        let mut core = CoupledMorinKhuurEngine::new(fs);
        core.set_vibrato_style(5.4, 0.22);
        // 提升大提琴快速分弓/换弓响应敏捷度，避免连续快弓憋哑
        core.set_articulation(0.0056, 0.0052, 0.12, 0.018);
        Self {
            core,
            eq_a0_l: BiquadPeak::peaking(66.0, 1.5, 4.2, fs),
            eq_a0_r: BiquadPeak::peaking(68.0, 1.5, 4.0, fs),
            eq_b1_l: BiquadPeak::peaking(175.0, 1.2, 4.8, fs),
            eq_b1_r: BiquadPeak::peaking(182.0, 1.2, 4.5, fs),
            // 削减马头琴核心 580–680 Hz 鼻音蜂鸣，转为更圆润厚实的大提琴木腔歌唱感
            eq_bridge_l: BiquadPeak::peaking(620.0, 1.1, -4.2, fs),
            eq_bridge_r: BiquadPeak::peaking(650.0, 1.1, -4.0, fs),
            // 1.45 kHz 大提琴琴码歌唱峰（替代原 2.95 kHz 深切，让弦弓空气感更自然通透）
            eq_air_l: BiquadPeak::peaking(1450.0, 1.25, 2.6, fs),
            eq_air_r: BiquadPeak::peaking(1520.0, 1.25, 2.4, fs),
            silk_lp_l: 0.0,
            silk_lp_r: 0.0,
            cur_f0_hz: 130.81,
            pitch_ratio: 1.0,
            cur_bow_vel: 0.0,
            cur_bow_force: 0.0,
            cur_vib_depth_semi: 0.20,
            vib_rate_hz: 5.4,
            vib_delay_s: 0.22,
            phrase_age_s: 0.0,
            human_rng: 0xC311_0A57,
            output_gain: 0.84,
            fs,
        }
    }

    /// 清空引擎内部延迟线与滤波器状态。
    pub fn reset(&mut self) {
        self.core.reset();
        self.eq_a0_l.reset();
        self.eq_a0_r.reset();
        self.eq_b1_l.reset();
        self.eq_b1_r.reset();
        self.eq_bridge_l.reset();
        self.eq_bridge_r.reset();
        self.eq_air_l.reset();
        self.eq_air_r.reset();
        self.silk_lp_l = 0.0;
        self.silk_lp_r = 0.0;
        self.phrase_age_s = 0.0;
    }

    /// 按 40 维 HL 标定倍率缩放核心声学参数。
    pub fn set_hl_scales(&mut self, s0: f32, s1: f32, s2: f32, s3: f32) {
        self.eq_a0_l = BiquadPeak::peaking(68.0, 1.8, (3.2 * s0).clamp(-2.0, 7.5), self.fs);
        self.eq_a0_r = BiquadPeak::peaking(70.0, 1.8, (3.0 * s0).clamp(-2.0, 7.5), self.fs);
        self.eq_b1_l = BiquadPeak::peaking(165.0, 1.3, (3.8 * s1).clamp(-2.0, 8.0), self.fs);
        self.eq_b1_r = BiquadPeak::peaking(172.0, 1.3, (3.6 * s1).clamp(-2.0, 8.0), self.fs);
        self.eq_bridge_l = BiquadPeak::peaking(1120.0, 1.5, (2.4 * s2).clamp(-3.0, 7.0), self.fs);
        self.eq_bridge_r = BiquadPeak::peaking(1180.0, 1.5, (2.2 * s2).clamp(-3.0, 7.0), self.fs);
        self.output_gain = (1.08 * s3).clamp(0.55, 1.95);
    }

    /// 设置目标基频与滑音过渡时长。
    pub fn set_target_note(&mut self, f0_hz: f32, glide_s: f32) {
        let next_f0 = f0_hz.clamp(62.0, 880.0);
        if libm::fabsf(next_f0 - self.cur_f0_hz) > 0.5 {
            self.phrase_age_s = 0.0;
            // 确定性每音揉弦速率微扰（±3.5%），避免连续长音机械同频
            let mut x = self.human_rng ^ next_f0.to_bits().rotate_left(7);
            if x == 0 {
                x = 0xC311_0A57;
            }
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.human_rng = x;
            let bipolar = ((x as f32) * (1.0 / 2_147_483_648.0)) - 1.0;
            let rate = (self.vib_rate_hz * (1.0 + 0.035 * bipolar)).clamp(3.6, 7.2);
            self.core.set_vibrato_style(rate, self.vib_delay_s);
        }
        self.cur_f0_hz = next_f0;
        self.core.set_bow_state(
            (self.cur_f0_hz * self.pitch_ratio).clamp(62.0, 880.0),
            self.cur_bow_vel,
            self.cur_bow_force,
            glide_s,
            self.cur_vib_depth_semi,
        );
    }

    /// 实时/离线连续弯音倍率（零堆分配）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        let r = if ratio.is_finite() {
            ratio.clamp(0.25, 4.0)
        } else {
            1.0
        };
        if (r - self.pitch_ratio).abs() < 1e-5 {
            return;
        }
        self.pitch_ratio = r;
        self.core.set_bow_state(
            (self.cur_f0_hz * self.pitch_ratio).clamp(62.0, 880.0),
            self.cur_bow_vel,
            self.cur_bow_force,
            0.008,
            self.cur_vib_depth_semi,
        );
    }

    /// 更新运弓速度与弓压。
    pub fn set_bow(&mut self, vel: f32, force: f32) {
        // 相比粗马尾弦，大提琴精炼松香与缠丝钢/羊肠弦运弓更柔顺，压低过量弓压以消除鼻音蜂鸣
        self.cur_bow_vel = vel * 0.80;
        self.cur_bow_force = force * 0.62;
        self.core
            .set_bow_expression(self.cur_bow_vel, self.cur_bow_force);
    }

    /// 设置揉弦速率、起揉延迟与深度。
    pub fn set_vibrato(&mut self, rate_hz: f32, delay_s: f32, depth_semi: f32) {
        self.vib_rate_hz = rate_hz.clamp(3.4, 7.5);
        self.vib_delay_s = delay_s.clamp(0.02, 0.55);
        self.cur_vib_depth_semi = depth_semi.clamp(0.0, 0.55);
        self.core
            .set_vibrato_style(self.vib_rate_hz, self.vib_delay_s);
        self.core.set_bow_state(
            self.cur_f0_hz,
            self.cur_bow_vel,
            self.cur_bow_force,
            0.02,
            self.cur_vib_depth_semi,
        );
    }

    /// 步进渲染单帧立体声样本。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let (mut l, mut r) = self.core.process_sample();
        // 柔和丝滑高切（fc ≈ 3.1 kHz）滤除高频干涩砂纸颗粒，保留大提琴温暖木腔与松香丝滑感
        let silk_a = (TWO_PI * 3100.0 / self.fs).clamp(0.10, 0.58);
        self.silk_lp_l += silk_a * (l - self.silk_lp_l);
        self.silk_lp_r += silk_a * (r - self.silk_lp_r);
        l = self.eq_air_l.tick(
            self.eq_bridge_l
                .tick(self.eq_b1_l.tick(self.eq_a0_l.tick(self.silk_lp_l))),
        );
        r = self.eq_air_r.tick(
            self.eq_bridge_r
                .tick(self.eq_b1_r.tick(self.eq_a0_r.tick(self.silk_lp_r))),
        );
        self.phrase_age_s += 1.0 / self.fs;
        // 缓慢运弓呼吸律动（0.42 Hz ±3.2%），赋予长音自然弓臂起伏
        let bow_breath = 1.0 + 0.032 * libm::sinf(TWO_PI * 0.42 * self.phrase_age_s);
        let g = self.output_gain * bow_breath;
        (libm::tanhf(l * g) * 0.90, libm::tanhf(r * g) * 0.90)
    }
}

// ============================================================================
// 6. 西洋青铜钟（CoupledBronzeBellEngine）
// ============================================================================

/// 西洋青铜钟可标定物理参数。
#[derive(Clone, Copy, Debug)]
pub struct BronzeBellParams {
    /// 耦合声学参数 `base_t60_s`。
    pub base_t60_s: f32,
    /// 耦合声学参数 `tierce_gain`。
    pub tierce_gain: f32,
    /// 耦合声学参数 `shimmer_gain`。
    pub shimmer_gain: f32,
    /// 耦合声学参数 `clapper_gain`。
    pub clapper_gain: f32,
    /// 耦合声学参数 `out_lp_alpha`。
    pub out_lp_alpha: f32,
    /// 耦合声学参数 `output_drive`。
    pub output_drive: f32,
}

impl Default for BronzeBellParams {
    fn default() -> Self {
        Self {
            base_t60_s: 5.2,
            tierce_gain: 0.92,
            shimmer_gain: 0.78,
            clapper_gain: 0.32,
            out_lp_alpha: 0.94,
            output_drive: 0.78,
        }
    }
}

#[derive(Clone, Debug)]
struct BronzeBellSlot {
    modes: [ModalResonator; 16],
    clapper_phase: f32,
    clapper_dur: f32,
    clapper_amp: f32,
    f0_hz: f32,
    age: u64,
}

impl BronzeBellSlot {
    fn new() -> Self {
        Self {
            modes: [ModalResonator::idle(); 16],
            clapper_phase: 1.0,
            clapper_dur: 0.002,
            clapper_amp: 0.0,
            f0_hz: 0.0,
            age: 0,
        }
    }

    fn reset(&mut self) {
        for m in &mut self.modes {
            m.reset();
        }
        self.clapper_phase = 1.0;
        self.clapper_amp = 0.0;
    }

    fn strike(&mut self, f0_hz: f32, vel: f32, fs: f32, p: &BronzeBellParams, age: u64) {
        let f0 = f0_hz.clamp(110.0, 2093.0);
        let v = vel.clamp(0.05, 1.0);
        self.f0_hz = f0;
        self.reset();
        // 经典欧洲教堂/音乐会青铜钟小三度泛音列 + 轻微双峰拍频（Doublet splitting）
        let specs: [(f32, f32, f32); 16] = [
            (0.500, 1.45, 0.24),                  // Hum（低八度深沉嗡鸣）
            (0.5012, 1.38, 0.14),                 // Hum doublet
            (1.000, 1.05, 0.44),                  // Prime（主音）
            (1.0016, 1.00, 0.20),                 // Prime doublet
            (1.189, 0.85, 0.30 * p.tierce_gain),  // Minor-Third Tierce（标志小三度）
            (1.1912, 0.80, 0.15 * p.tierce_gain), // Tierce doublet
            (1.498, 0.68, 0.22),                  // Quint（纯五度）
            (2.000, 0.58, 0.36),                  // Nominal（高八度亮丽冠音）
            (2.0025, 0.54, 0.16),                 // Nominal doublet
            (2.514, 0.42, 0.20 * p.shimmer_gain), // Deciem
            (2.996, 0.36, 0.22 * p.shimmer_gain), // Twelfth
            (3.485, 0.28, 0.15 * p.shimmer_gain),
            (4.000, 0.25, 0.20 * p.shimmer_gain), // Double octave
            (4.820, 0.18, 0.14 * p.shimmer_gain),
            (5.680, 0.14, 0.12 * p.shimmer_gain),
            (6.740, 0.11, 0.09 * p.shimmer_gain),
        ];
        let base_t60 = (p.base_t60_s * libm::powf(293.66 / f0, 0.30)).clamp(2.0, 8.8);
        let v_hi = 0.35 + 0.65 * v;
        for (i, &(r, ts, g)) in specs.iter().enumerate() {
            let fm = f0 * r;
            if fm < fs * 0.44 {
                let g_eff = if i < 4 { g } else { g * v_hi };
                self.modes[i].configure_impulse(fm, (base_t60 * ts).max(0.12), g_eff, fs);
            } else {
                self.modes[i] = ModalResonator::idle();
            }
        }
        // 金属钟舌短促硬接触脉宽（~0.25..0.68ms），充分激出 2k~6kHz 青铜钟耀辉泛音
        self.clapper_dur = (0.00068 - 0.00042 * v).clamp(0.00022, 0.00080);
        self.clapper_phase = 0.0;
        self.clapper_amp = 0.85 * libm::powf(v, 1.30);
        self.age = age;
    }

    #[inline]
    fn tick(&mut self, fs: f32, p: &BronzeBellParams) -> (f32, f32) {
        let mut exc = 0.0_f32;
        if self.clapper_phase < 1.0 {
            let n_samp = (self.clapper_dur * fs).max(5.0);
            let s = libm::sinf(PI * self.clapper_phase);
            exc = self.clapper_amp * (s * s) * (2.0 / n_samp);
            self.clapper_phase += 1.0 / n_samp;
        }
        let mut l = 0.0_f32;
        let mut r = 0.0_f32;
        for (i, m) in self.modes.iter_mut().enumerate() {
            let y = m.tick(exc);
            if i % 2 == 0 {
                l += y;
                r += y * 0.82;
            } else {
                l += y * 0.82;
                r += y;
            }
        }
        let cl = exc * p.clapper_gain * 0.55;
        (l + cl, r + cl)
    }
}

/// 西洋青铜钟 4 复音耦合引擎。
#[derive(Clone, Debug)]
pub struct CoupledBronzeBellEngine {
    /// 耦合声学参数 `params`。
    pub params: BronzeBellParams,
    slots: [BronzeBellSlot; 4],
    lp_l: f32,
    lp_r: f32,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
    age_counter: u64,
    fs: f32,
}

impl CoupledBronzeBellEngine {
    /// 实时/离线连续弯音倍率（零堆分配）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        let r = if ratio.is_finite() {
            ratio.clamp(0.25, 4.0)
        } else {
            1.0
        };
        for s in &mut self.slots {
            for m in &mut s.modes {
                m.set_pitch_ratio(r);
            }
        }
    }

    /// 构造耦合物理建模引擎实例。
    pub fn new(sample_rate: f32) -> Self {
        let fs = sample_rate.max(8_000.0);
        Self {
            params: BronzeBellParams::default(),
            slots: core::array::from_fn(|_| BronzeBellSlot::new()),
            lp_l: 0.0,
            lp_r: 0.0,
            dc_l: DcBlocker::new(22.0, fs),
            dc_r: DcBlocker::new(22.0, fs),
            age_counter: 0,
            fs,
        }
    }

    /// 清空引擎内部延迟线与滤波器状态。
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.reset();
        }
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 按 40 维 HL 标定倍率缩放核心声学参数。
    pub fn set_hl_scales(&mut self, s0: f32, s1: f32, s2: f32, s3: f32, s4: f32, s5: f32) {
        let base = BronzeBellParams::default();
        self.params.base_t60_s = (base.base_t60_s * s0).clamp(1.6, 7.5);
        self.params.tierce_gain = (base.tierce_gain * s1).clamp(0.25, 1.35);
        self.params.shimmer_gain = (base.shimmer_gain * s2).clamp(0.12, 1.25);
        self.params.clapper_gain = (base.clapper_gain * s3).clamp(0.12, 1.25);
        self.params.out_lp_alpha = (base.out_lp_alpha * s4).clamp(0.55, 0.98);
        self.params.output_drive = (base.output_drive * s5).clamp(0.65, 3.0);
    }

    /// 触发敲击激励。
    pub fn strike(&mut self, f0_hz: f32, velocity: f32) {
        self.age_counter += 1;
        let f_clamped = f0_hz.clamp(110.0, 2093.0);
        let idx = self
            .slots
            .iter()
            .position(|s| {
                s.age > 0 && s.f0_hz > 20.0 && libm::fabsf(s.f0_hz - f_clamped) / f_clamped < 0.03
            })
            .unwrap_or_else(|| {
                self.slots
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, s)| s.age)
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });
        self.slots[idx].strike(f0_hz, velocity, self.fs, &self.params, self.age_counter);
    }

    /// 步进渲染单帧立体声样本。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut sl = 0.0_f32;
        let mut sr = 0.0_f32;
        for s in &mut self.slots {
            let (l, r) = s.tick(self.fs, &self.params);
            sl += l;
            sr += r;
        }
        let a = self.params.out_lp_alpha;
        self.lp_l += a * (sl - self.lp_l);
        self.lp_r += a * (sr - self.lp_r);
        let drv = self.params.output_drive;
        let l = libm::tanhf(self.lp_l * drv) * 0.88;
        let r = libm::tanhf(self.lp_r * drv) * 0.88;
        (self.dc_l.tick(l), self.dc_r.tick(r))
    }
}

// ============================================================================
// 7. 音乐会定音鼓（CoupledConcertTimpaniEngine）
// ============================================================================

/// 音乐会定音鼓可标定物理参数。
#[derive(Clone, Copy, Debug)]
pub struct ConcertTimpaniParams {
    /// 耦合声学参数 `base_t60_s`。
    pub base_t60_s: f32,
    /// 耦合声学参数 `kettle_air_gain`。
    pub kettle_air_gain: f32,
    /// 耦合声学参数 `overtone_gain`。
    pub overtone_gain: f32,
    /// 耦合声学参数 `mallet_thump`。
    pub mallet_thump: f32,
    /// 耦合声学参数 `out_lp_alpha`。
    pub out_lp_alpha: f32,
    /// 耦合声学参数 `output_drive`。
    pub output_drive: f32,
}

impl Default for ConcertTimpaniParams {
    fn default() -> Self {
        Self {
            base_t60_s: 2.85,
            kettle_air_gain: 0.34,
            overtone_gain: 1.05,
            mallet_thump: 0.32,
            out_lp_alpha: 0.82,
            output_drive: 0.94,
        }
    }
}

#[derive(Clone, Debug)]
struct TimpaniSlot {
    modes: [ModalResonator; 12],
    kettle: ModalResonator,
    f0_hz: f32,
    mallet_phase: f32,
    mallet_dur: f32,
    mallet_amp: f32,
    age: u64,
}

impl TimpaniSlot {
    fn new() -> Self {
        Self {
            modes: [ModalResonator::idle(); 12],
            kettle: ModalResonator::idle(),
            f0_hz: 0.0,
            mallet_phase: 1.0,
            mallet_dur: 0.006,
            mallet_amp: 0.0,
            age: 0,
        }
    }

    fn reset(&mut self) {
        for m in &mut self.modes {
            m.reset();
        }
        self.kettle.reset();
        self.f0_hz = 0.0;
        self.mallet_phase = 1.0;
        self.mallet_amp = 0.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn strike(
        &mut self,
        f0_hz: f32,
        vel: f32,
        hand: u8,
        fs: f32,
        p: &ConcertTimpaniParams,
        age: u64,
        re_excite: bool,
    ) {
        let f0 = f0_hz.clamp(55.0, 260.0);
        let v = vel.clamp(0.05, 1.0);
        if !re_excite {
            self.reset();
        }
        self.f0_hz = f0;
        let hand_det = if hand.is_multiple_of(2) { 1.0 } else { 1.0008 };
        // 定音鼓铜锅空气加载后的著名谐波列：(1,1)=1.00, (2,1)=1.50, (3,1)=1.98, (4,1)=2.44, (5,1)=2.91
        // 外加被铜锅强烈阻尼的轴对称 (0,1) 模态 (~0.84)
        let specs: [(f32, f32, f32); 12] = [
            (0.840, 0.12, 0.14),                   // (0,1) 快速衰减轴对称低频冲击
            (1.000, 1.00, 0.52),                   // (1,1) 清晰主音高
            (1.500, 0.72, 0.44 * p.overtone_gain), // (2,1) 纯五度泛音
            (1.982, 0.52, 0.36 * p.overtone_gain), // (3,1) 八度泛音
            (2.442, 0.36, 0.28 * p.overtone_gain), // (4,1)
            (2.905, 0.26, 0.24 * p.overtone_gain), // (5,1)
            (1.830, 0.16, 0.12 * p.overtone_gain), // (0,2)
            (2.280, 0.13, 0.11 * p.overtone_gain), // (1,2)
            (3.380, 0.16, 0.18 * p.overtone_gain),
            (3.860, 0.13, 0.15 * p.overtone_gain),
            (4.420, 0.10, 0.12 * p.overtone_gain),
            (5.150, 0.08, 0.10 * p.overtone_gain),
        ];
        let base_t60 = (p.base_t60_s * libm::powf(98.0 / f0, 0.32)).clamp(1.2, 4.8);
        let v_hi = 0.35 + 0.65 * v;
        let damp_keep = 0.74_f32;
        for (i, &(r, ts, g)) in specs.iter().enumerate() {
            let fm = f0 * r * hand_det;
            if fm < fs * 0.42 {
                let g_eff = if i <= 1 { g } else { g * v_hi };
                if re_excite {
                    self.modes[i].reconfigure_keep_state(
                        fm,
                        (base_t60 * ts).max(0.05),
                        g_eff,
                        damp_keep,
                        fs,
                    );
                } else {
                    self.modes[i].configure_impulse(fm, (base_t60 * ts).max(0.05), g_eff, fs);
                }
            }
        }
        // 铜锅封闭气腔共鸣（增强基频下潜与交响厅厚重感）
        if re_excite {
            self.kettle.reconfigure_keep_state(
                f0 * 1.0004,
                (base_t60 * 0.92).max(0.5),
                p.kettle_air_gain * 0.45,
                0.80,
                fs,
            );
        } else {
            self.kettle.configure_impulse(
                f0 * 1.0004,
                (base_t60 * 0.92).max(0.5),
                p.kettle_air_gain * 0.45,
                fs,
            );
        }

        // 毡包定音鼓槌接触脉宽（~1.2–3.8 ms，确保滚奏清晰颗粒感与 250~1000 Hz 鼓皮泛音起振）
        self.mallet_dur = (0.0038 - 0.0022 * v).clamp(0.0012, 0.0042);
        self.mallet_phase = 0.0;
        self.mallet_amp = (if re_excite { 0.78 } else { 0.95 }) * libm::powf(v, 1.35);
        self.age = age;
    }

    #[inline]
    fn tick(&mut self, fs: f32, p: &ConcertTimpaniParams) -> f32 {
        let mut exc = 0.0_f32;
        let mut skin_slap = 0.0_f32;
        if self.mallet_phase < 1.0 {
            let n_samp = (self.mallet_dur * fs).max(10.0);
            let s = libm::sinf(PI * self.mallet_phase);
            exc = self.mallet_amp * (s * s) * (2.0 / n_samp);
            // 鼓槌触皮瞬态（前 25% 接触窗），激出小牛皮/聚酯膜 300–1000 Hz 清晰滚奏颗粒
            if self.mallet_phase < 0.25 {
                let sc = libm::sinf(PI * (self.mallet_phase / 0.25));
                skin_slap = self.mallet_amp * (sc * sc) * (1.3 / (0.25 * n_samp));
            }
            self.mallet_phase += 1.0 / n_samp;
        }
        let mut sum = 0.0_f32;
        for (i, m) in self.modes.iter_mut().enumerate() {
            let e = if i <= 2 {
                exc
            } else {
                exc * 0.60 + skin_slap * 0.65
            };
            sum += m.tick(e);
        }
        let air = self.kettle.tick(exc);
        sum + air + (exc * 1.4 + skin_slap * 0.7) * p.mallet_thump
    }
}

/// 音乐会定音鼓 6 复音耦合引擎（同音高滚奏原地连续激励零咔哒 + 交替左右槌微差）。
#[derive(Clone, Debug)]
pub struct CoupledConcertTimpaniEngine {
    /// 耦合声学参数 `params`。
    pub params: ConcertTimpaniParams,
    slots: [TimpaniSlot; 6],
    lp: f32,
    dc: DcBlocker,
    hand_toggle: u8,
    age_counter: u64,
    fs: f32,
}

impl CoupledConcertTimpaniEngine {
    /// 实时/离线连续弯音倍率（零堆分配，支持交响定音鼓踏板滑音）。
    #[inline]
    pub fn set_pitch_ratio(&mut self, ratio: f32) {
        let r = if ratio.is_finite() {
            ratio.clamp(0.25, 4.0)
        } else {
            1.0
        };
        for s in &mut self.slots {
            for m in &mut s.modes {
                m.set_pitch_ratio(r);
            }
            s.kettle.set_pitch_ratio(r);
        }
    }

    /// 构造耦合物理建模引擎实例。
    pub fn new(sample_rate: f32) -> Self {
        let fs = sample_rate.max(8_000.0);
        Self {
            params: ConcertTimpaniParams::default(),
            slots: core::array::from_fn(|_| TimpaniSlot::new()),
            lp: 0.0,
            dc: DcBlocker::new(20.0, fs),
            hand_toggle: 0,
            age_counter: 0,
            fs,
        }
    }

    /// 清空引擎内部延迟线与滤波器状态。
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.reset();
        }
        self.lp = 0.0;
        self.dc.reset();
    }

    /// 按 40 维 HL 标定倍率缩放核心声学参数。
    pub fn set_hl_scales(&mut self, s0: f32, s1: f32, s2: f32, s3: f32, s4: f32, s5: f32) {
        let base = ConcertTimpaniParams::default();
        self.params.base_t60_s = (base.base_t60_s * s0).clamp(0.85, 4.5);
        self.params.kettle_air_gain = (base.kettle_air_gain * s1).clamp(0.15, 1.15);
        self.params.overtone_gain = (base.overtone_gain * s2).clamp(0.20, 1.25);
        self.params.mallet_thump = (base.mallet_thump * s3).clamp(0.10, 0.95);
        self.params.out_lp_alpha = (base.out_lp_alpha * s4).clamp(0.12, 0.65);
        self.params.output_drive = (base.output_drive * s5).clamp(0.70, 3.2);
    }

    /// 触发敲击激励。
    pub fn strike(&mut self, f0_hz: f32, velocity: f32) {
        self.age_counter += 1;
        self.hand_toggle = self.hand_toggle.wrapping_add(1);
        // 若已有同音高鼓面在振动，原地叠加激励（真实滚奏物理，杜绝硬复位咔哒声）
        let f0 = f0_hz.clamp(55.0, 260.0);
        let existing = self
            .slots
            .iter()
            .position(|s| s.age > 0 && (s.f0_hz - f0).abs() < 1.5);
        let (idx, re_excite) = if let Some(i) = existing {
            (i, true)
        } else {
            let i = self
                .slots
                .iter()
                .enumerate()
                .min_by_key(|(_, s)| s.age)
                .map(|(i, _)| i)
                .unwrap_or(0);
            (i, false)
        };
        self.slots[idx].strike(
            f0,
            velocity,
            self.hand_toggle,
            self.fs,
            &self.params,
            self.age_counter,
            re_excite,
        );
    }

    /// 步进渲染单帧立体声样本。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut s = 0.0_f32;
        for slot in &mut self.slots {
            s += slot.tick(self.fs, &self.params);
        }
        self.lp += self.params.out_lp_alpha * (s - self.lp);
        let y = libm::tanhf(self.dc.tick(self.lp * self.params.output_drive)) * 0.90;
        (y, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coupled_western_seven_engines_render_clean_finite_headroom() {
        let sr = 48_000.0;

        let mut piano = CoupledConcertGrandEngine::new(sr);
        piano.note_on(261.63, 0.85);
        piano.note_on(329.63, 0.78);
        let mut pk = 0.0_f32;
        for i in 0..16_000 {
            if i == 12_000 {
                piano.note_off_all();
            }
            let (l, r) = piano.process_sample();
            assert!(l.is_finite() && r.is_finite());
            pk = pk.max(l.abs()).max(r.abs());
        }
        assert!(pk > 0.05 && pk < 0.98, "piano pk={pk}");

        let mut gtr = CoupledNylonGuitarEngine::new(sr);
        gtr.pluck(196.0, 0.82);
        let mut pk_g = 0.0_f32;
        for _ in 0..12_000 {
            let (l, r) = gtr.process_sample();
            assert!(l.is_finite() && r.is_finite());
            pk_g = pk_g.max(l.abs()).max(r.abs());
        }
        assert!(pk_g > 0.05 && pk_g < 0.98, "guitar pk={pk_g}");

        let mut marimba = CoupledRosewoodMarimbaEngine::new(sr);
        marimba.strike(329.63, 0.85);
        let mut pk_m = 0.0_f32;
        for _ in 0..12_000 {
            let (l, r) = marimba.process_sample();
            assert!(l.is_finite() && r.is_finite());
            pk_m = pk_m.max(l.abs()).max(r.abs());
        }
        assert!(pk_m > 0.05 && pk_m < 0.98, "marimba pk={pk_m}");

        let mut rhodes = CoupledRhodesTineEngine::new(sr);
        rhodes.note_on(293.66, 0.85);
        let mut pk_r = 0.0_f32;
        for _ in 0..12_000 {
            let (l, r) = rhodes.process_sample();
            assert!(l.is_finite() && r.is_finite());
            pk_r = pk_r.max(l.abs()).max(r.abs());
        }
        assert!(pk_r > 0.05 && pk_r < 0.98, "rhodes pk={pk_r}");

        let mut cello = CoupledChamberCelloEngine::new(sr);
        cello.set_target_note(130.81, 0.0);
        cello.set_bow(0.68, 0.48);
        let mut pk_c = 0.0_f32;
        for _ in 0..24_000 {
            let (l, r) = cello.process_sample();
            assert!(l.is_finite() && r.is_finite());
            pk_c = pk_c.max(l.abs()).max(r.abs());
        }
        assert!(pk_c > 0.04 && pk_c < 0.98, "cello pk={pk_c}");

        let mut bell = CoupledBronzeBellEngine::new(sr);
        bell.strike(293.66, 0.85);
        let mut pk_b = 0.0_f32;
        for _ in 0..12_000 {
            let (l, r) = bell.process_sample();
            assert!(l.is_finite() && r.is_finite());
            pk_b = pk_b.max(l.abs()).max(r.abs());
        }
        assert!(pk_b > 0.05 && pk_b < 0.98, "bell pk={pk_b}");

        let mut timpani = CoupledConcertTimpaniEngine::new(sr);
        timpani.strike(98.0, 0.88);
        let mut pk_t = 0.0_f32;
        for _ in 0..12_000 {
            let (l, r) = timpani.process_sample();
            assert!(l.is_finite() && r.is_finite());
            pk_t = pk_t.max(l.abs()).max(r.abs());
        }
        assert!(pk_t > 0.05 && pk_t < 0.98, "timpani pk={pk_t}");
    }
}
