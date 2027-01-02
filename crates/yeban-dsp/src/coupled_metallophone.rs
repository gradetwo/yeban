//! 耦合多模态金石打击乐物理建模引擎（零堆分配、实时音频安全）：
//!
//! 1. [`CoupledBianzhongEngine`]（编钟）：参照曾侯乙合瓦形（杏仁截面）青铜编钟，16 模态耦合钟体振子组 +
//!    **一钟双音**（正鼓隧音 vs 侧鼓鼓音，小三度/大三度双基频）+ 椭圆壳体双模微拍频 + Hertzian 撞木/毡槌非线性接触脉冲。
//! 2. [`CoupledBianqingEngine`]（编磬）：参照战国/汉代 L 形灵璧石/玉石编磬，14 模态弯曲/扭转石板振子组 +
//!    硬木/角槌瞬态击石声 + 清越剔透无铜嗡的晶莹余韵。

#![allow(clippy::excessive_precision)]

/// 编钟耦合声学参数（供 40 维 HL 表现力闭环标定）。
#[derive(Clone, Copy, Debug)]
pub struct CalibratedBianzhongParams {
    /// 衰减时间倍率（`0.65..=1.45`，控制青铜余韵长短）。
    pub decay_scale: f32,
    /// 撞槌硬度（`0.15..=0.95`，越高高阶青铜泛音越亮）。
    pub mallet_hardness: f32,
    /// 椭圆壳体双模拍频深度（`0.0..=1.5`，模拟合瓦形钟壁微失谐拍音）。
    pub beat_depth: f32,
    /// 青铜中高频泛音阻尼斜率（`0.55..=1.60`）。
    pub hf_damp_scale: f32,
    /// 钟腔低频嗡鸣增益（`0.60..=1.50`）。
    pub hum_gain: f32,
    /// 输出低通截止系数（`0.08..=0.55`）。
    pub out_lp_alpha: f32,
}

impl Default for CalibratedBianzhongParams {
    fn default() -> Self {
        // 40 维 HL 标定 + 审听青铜泛音明亮度微调（庄重青铜双模微拍频 + 清晰撞木铜辉）
        Self {
            decay_scale: 0.9000,
            mallet_hardness: 0.6800,
            beat_depth: 0.7828,
            hf_damp_scale: 0.8600,
            hum_gain: 0.8500,
            out_lp_alpha: 0.5000,
        }
    }
}

/// 编磬耦合声学参数（供 40 维 HL 表现力闭环标定）。
#[derive(Clone, Copy, Debug)]
pub struct CalibratedBianqingParams {
    /// 石板余韵衰减时间倍率（`0.65..=1.45`）。
    pub decay_scale: f32,
    /// 木槌/角槌击石硬度（`0.20..=0.95`）。
    pub mallet_hardness: f32,
    /// 击石瞬态脆响比例（`0.30..=1.60`）。
    pub click_mix: f32,
    /// 高阶非谐石板泛音阻尼斜率（`0.60..=1.60`）。
    pub hf_damp_scale: f32,
    /// 清越明亮度增益（`0.65..=1.45`）。
    pub shimmer_gain: f32,
    /// 输出低通截止系数（`0.12..=0.65`）。
    pub out_lp_alpha: f32,
}

impl Default for CalibratedBianqingParams {
    fn default() -> Self {
        // 40 维 HL 标定参数（清越玉石高频泛音与晶莹余韵）
        Self {
            decay_scale: 1.24,
            mallet_hardness: 0.82,
            click_mix: 1.07,
            hf_damp_scale: 0.74,
            shimmer_gain: 1.38,
            out_lp_alpha: 0.62,
        }
    }
}

/// 精确阻尼复极点模态振子（零相位漂移，支持超长余韵且无数值发散）。
#[derive(Clone, Copy, Default)]
struct ComplexMode {
    re: f32,
    im: f32,
    a: f32, // r * cos(w)
    b: f32, // r * sin(w)
    gain_l: f32,
    gain_r: f32,
}

impl ComplexMode {
    #[inline]
    fn configure(&mut self, freq_hz: f32, tau_s: f32, gain_l: f32, gain_r: f32, sr: f32) {
        let f = freq_hz.clamp(24.0, sr * 0.44);
        let w = core::f32::consts::TAU * f / sr;
        let r = libm::expf(-1.0 / (tau_s.max(0.008) * sr));
        self.a = r * libm::cosf(w);
        self.b = r * libm::sinf(w);
        self.gain_l = gain_l;
        self.gain_r = gain_r;
    }

    #[inline]
    fn reset(&mut self) {
        self.re = 0.0;
        self.im = 0.0;
    }

    #[inline]
    fn excite(&mut self, amp: f32) {
        self.re += amp;
    }

    #[inline]
    fn step(&mut self) -> (f32, f32) {
        let nr = self.a * self.re - self.b * self.im;
        let ni = self.b * self.re + self.a * self.im;
        self.re = nr;
        self.im = ni;
        (nr * self.gain_l, nr * self.gain_r)
    }
}

/// 轻量直流阻断器。
#[derive(Clone, Copy, Default)]
struct MetalDcBlocker {
    x1: f32,
    y1: f32,
}

impl MetalDcBlocker {
    #[inline]
    fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + 0.9965 * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
}

// ============================================================================
// 1. 编钟（CoupledBianzhongEngine）——16 模态合瓦形青铜双音编钟
// ============================================================================

/// 单台编钟发声槽（16 模态，含正鼓/侧鼓双音与双模微拍频）。
#[derive(Clone)]
struct BianzhongSlot {
    modes: [ComplexMode; 16],
    mallet_rem: usize,
    mallet_len: usize,
    mallet_amp: f32,
    mallet_lp: f32,
    rng: u32,
    freq_hz: f32,
    age_s: f32,
    active: bool,
}

impl BianzhongSlot {
    fn new(seed: u32) -> Self {
        Self {
            modes: [ComplexMode::default(); 16],
            mallet_rem: 0,
            mallet_len: 1,
            mallet_amp: 0.0,
            mallet_lp: 0.0,
            rng: seed,
            freq_hz: 0.0,
            age_s: 10.0,
            active: false,
        }
    }

    fn reset(&mut self) {
        for m in &mut self.modes {
            m.reset();
        }
        self.mallet_rem = 0;
        self.mallet_lp = 0.0;
        self.age_s = 10.0;
        self.active = false;
    }

    /// 击响编钟：`strike_pos = 0.0` 为正鼓隧音，`1.0` 为侧鼓鼓音（约小三度上移）。
    fn strike(
        &mut self,
        freq_hz: f32,
        velocity: f32,
        strike_pos: f32,
        params: &CalibratedBianzhongParams,
        sr: f32,
    ) {
        let f0 = freq_hz.clamp(65.0, 2200.0);
        let vel = velocity.clamp(0.05, 1.0);
        let sp = strike_pos.clamp(0.0, 1.0);
        // 合瓦形编钟正鼓(1.0) vs 侧鼓(小三度 ~1.1892) 频比，以及典型青铜壳体模态群
        let base_f = f0 * (1.0 + 0.1892 * sp);
        // 低音大甬钟余韵更长，高音钮钟余韵紧凑
        let reg_tau = libm::powf((261.63 / base_f).clamp(0.28, 2.2), 0.52)
            * params.decay_scale.clamp(0.55, 1.65);
        let hf_damp = params.hf_damp_scale.clamp(0.50, 1.80);
        let hard = params.mallet_hardness.clamp(0.10, 0.98);
        let beat = params.beat_depth.clamp(0.0, 1.6);

        // 16 模态频比：(freq_ratio, rel_amp, base_tau_s, pan_bias)
        // 含基频双模(0,1)、小三度侧鼓交感(2)、纯五度/小六度(3,4)、八度双模(5,6)、高次青铜亮辉(7..15)
        let split_lo = 1.0 - 0.0008 * beat;
        let split_hi = 1.0 + 0.0008 * beat;
        let split_2 = 1.0 + 0.0022 * beat;
        let side_ratio = if sp < 0.5 { 1.1892 } else { 0.8409 };
        let spec: [(f32, f32, f32, f32); 16] = [
            (split_lo, 1.00 * params.hum_gain, 2.35, -0.06),
            (split_hi, 0.36 * beat.min(1.0) * params.hum_gain, 2.05, 0.06),
            (side_ratio, 0.14 + 0.10 * sp, 1.15, -0.10),
            (1.4980, 0.24, 1.10, 0.09),
            (2.0000, 0.54, 1.25, -0.05),
            (2.0000 * split_2, 0.22 * beat.min(1.0), 1.02, 0.05),
            (2.4120, 0.26, 0.68, -0.11),
            (2.9960, 0.32, 0.62, 0.10),
            (3.4850, 0.16, 0.42, -0.08),
            (4.0180, 0.22, 0.38, 0.08),
            (4.6900, 0.12, 0.26, -0.12),
            (5.3800, 0.11, 0.21, 0.11),
            (6.1400, 0.085, 0.16, -0.09),
            (7.0500, 0.065, 0.12, 0.09),
            (8.2200, 0.045, 0.09, -0.07),
            (9.4800, 0.032, 0.07, 0.07),
        ];

        for (i, &(ratio, amp, tau0, pan)) in spec.iter().enumerate() {
            let mf = base_f * ratio;
            if mf >= sr * 0.43 {
                self.modes[i].reset();
                self.modes[i].gain_l = 0.0;
                self.modes[i].gain_r = 0.0;
                continue;
            }
            // 槌硬度决定高阶泛音激发衰减曲线（软毡槌压抑高频，硬木槌激发明亮铜辉）
            let hi_roll = libm::powf(ratio, -(1.10 - 0.82 * hard));
            let tau = (tau0 * reg_tau) / libm::powf(ratio, 0.28 * hf_damp);
            let gl = 0.5 + pan;
            let gr = 0.5 - pan;
            self.modes[i].configure(mf, tau.clamp(0.015, 5.5), gl, gr, sr);
            // 重击时保留轻微已有余韵避免硬截断咔声
            self.modes[i].excite(amp * hi_roll * vel * 0.26);
        }

        // Hertzian 半正弦撞木瞬态脉冲（1.6–4.5 ms）
        let dur_ms = 4.2 - 2.5 * hard;
        self.mallet_len = ((dur_ms * 0.001 * sr) as usize).max(16);
        self.mallet_rem = self.mallet_len;
        self.mallet_amp = vel * (0.12 + 0.16 * hard);
        self.age_s = 0.0;
        self.active = true;
    }

    #[inline]
    fn step(&mut self, sr: f32) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        let mut sl = 0.0_f32;
        let mut sr_out = 0.0_f32;
        for m in &mut self.modes {
            let (ml, mr) = m.step();
            sl += ml;
            sr_out += mr;
        }
        if self.mallet_rem > 0 {
            let u = 1.0 - (self.mallet_rem as f32) / (self.mallet_len as f32);
            let pulse = libm::sinf(core::f32::consts::PI * u);
            let pulse_sq = pulse * pulse;
            let mut x = self.rng;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.rng = x;
            let wn = ((x as f32) * (1.0 / 2147483648.0)) - 1.0;
            self.mallet_lp += 0.22 * (wn - self.mallet_lp);
            let thud = self.mallet_amp * pulse_sq * (0.65 + 0.35 * self.mallet_lp);
            sl += thud;
            sr_out += thud;
            self.mallet_rem -= 1;
        }
        self.age_s += 1.0 / sr;
        if self.age_s > 6.0 && (sl.abs() + sr_out.abs()) < 1e-6 {
            self.active = false;
        }
        (sl, sr_out)
    }
}

/// 编钟耦合声学引擎（6 复音合瓦形青铜编钟，支持正鼓/侧鼓双音与连击余韵叠加）。
#[derive(Clone)]
pub struct CoupledBianzhongEngine {
    slots: [BianzhongSlot; 6],
    next_slot: usize,
    params: CalibratedBianzhongParams,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: MetalDcBlocker,
    dc_r: MetalDcBlocker,
    fs: f32,
}

impl CoupledBianzhongEngine {
    /// 以默认青铜编钟参数构造引擎。
    pub fn new(fs: f32) -> Self {
        Self::with_params(fs, CalibratedBianzhongParams::default())
    }

    /// 使用自定义参数构造编钟引擎（供 40 维 HL 标定）。
    pub fn with_params(fs: f32, params: CalibratedBianzhongParams) -> Self {
        let sr = fs.max(8_000.0);
        let slots = core::array::from_fn(|i| BianzhongSlot::new(0x425A_1001 + (i as u32) * 97));
        Self {
            slots,
            next_slot: 0,
            params,
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: MetalDcBlocker::default(),
            dc_r: MetalDcBlocker::default(),
            fs: sr,
        }
    }

    /// 重置所有钟体振子。
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.reset();
        }
        self.out_lp_l = 0.0;
        self.out_lp_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 正鼓击钟（隧音）。
    pub fn strike(&mut self, freq_hz: f32, velocity: f32) {
        self.strike_at(freq_hz, velocity, 0.0);
    }

    /// 指定击位敲击编钟（`strike_pos`: `0.0` 正鼓隧音 / `1.0` 侧鼓鼓音）。
    pub fn strike_at(&mut self, freq_hz: f32, velocity: f32, strike_pos: f32) {
        let f_clamped = freq_hz.clamp(65.0, 2200.0);
        // 同音高钟体连击时复用并适度阻尼原余振（模拟钟槌触钟抑振），防止多副本同相叠加破音
        let reuse = self.slots.iter().position(|s| {
            s.active && s.freq_hz > 20.0 && libm::fabsf(s.freq_hz - f_clamped) / f_clamped < 0.03
        });
        let idx = if let Some(i) = reuse {
            for m in &mut self.slots[i].modes {
                m.re *= 0.52;
                m.im *= 0.52;
            }
            i
        } else {
            let i = self.next_slot % self.slots.len();
            self.next_slot = (i + 1) % self.slots.len();
            i
        };
        self.slots[idx].freq_hz = f_clamped;
        self.slots[idx].strike(freq_hz, velocity, strike_pos, &self.params, self.fs);
    }

    /// 单样本立体声输出（线性裕度保护）。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut l = 0.0_f32;
        let mut r = 0.0_f32;
        for s in &mut self.slots {
            let (sl, sr) = s.step(self.fs);
            l += sl;
            r += sr;
        }
        let alpha = self.params.out_lp_alpha.clamp(0.06, 0.70);
        self.out_lp_l += alpha * (l - self.out_lp_l);
        self.out_lp_r += alpha * (r - self.out_lp_r);
        let dl = self.dc_l.process(self.out_lp_l);
        let dr = self.dc_r.process(self.out_lp_r);
        (
            0.95 * libm::tanhf((dl * 1.45) / 0.95),
            0.95 * libm::tanhf((dr * 1.45) / 0.95),
        )
    }
}

// ============================================================================
// 2. 编磬（CoupledBianqingEngine）——14 模态 L 形灵璧石/玉石编磬
// ============================================================================

#[derive(Clone)]
struct BianqingSlot {
    modes: [ComplexMode; 14],
    click_rem: usize,
    click_len: usize,
    click_amp: f32,
    click_hp_prev: f32,
    rng: u32,
    freq_hz: f32,
    age_s: f32,
    active: bool,
}

impl BianqingSlot {
    fn new(seed: u32) -> Self {
        Self {
            modes: [ComplexMode::default(); 14],
            click_rem: 0,
            click_len: 1,
            click_amp: 0.0,
            click_hp_prev: 0.0,
            rng: seed,
            freq_hz: 0.0,
            age_s: 10.0,
            active: false,
        }
    }

    fn reset(&mut self) {
        for m in &mut self.modes {
            m.reset();
        }
        self.click_rem = 0;
        self.click_hp_prev = 0.0;
        self.age_s = 10.0;
        self.active = false;
    }

    fn strike(&mut self, freq_hz: f32, velocity: f32, params: &CalibratedBianqingParams, sr: f32) {
        let f0 = freq_hz.clamp(196.0, 3600.0);
        let vel = velocity.clamp(0.05, 1.0);
        let reg_tau =
            libm::powf((523.25 / f0).clamp(0.32, 1.9), 0.48) * params.decay_scale.clamp(0.55, 1.65);
        let hf_damp = params.hf_damp_scale.clamp(0.50, 1.80);
        let hard = params.mallet_hardness.clamp(0.15, 0.98);
        let shim = params.shimmer_gain.clamp(0.50, 1.65);

        // L 形石磬弯曲/扭转非谐模态群（清越玉石感：纯基频 + 2.756 弯曲二阶 + 3.92 L折角耦合 + 5.40 三阶）
        let spec: [(f32, f32, f32, f32); 14] = [
            (1.0000, 1.00, 1.85, -0.05),
            (1.0009, 0.18, 1.55, 0.05),
            (1.9950, 0.16, 0.72, -0.08),
            (2.7560, 0.44 * shim, 0.78, 0.09),
            (2.7640, 0.14 * shim, 0.62, -0.09),
            (3.9180, 0.24 * shim, 0.46, 0.08),
            (4.8200, 0.16 * shim, 0.34, -0.07),
            (5.4040, 0.20 * shim, 0.28, 0.10),
            (6.4600, 0.11 * shim, 0.20, -0.10),
            (7.3800, 0.085 * shim, 0.14, 0.08),
            (8.6200, 0.060 * shim, 0.10, -0.08),
            (9.8800, 0.042 * shim, 0.075, 0.06),
            (11.400, 0.028 * shim, 0.055, -0.06),
            (13.100, 0.018 * shim, 0.040, 0.05),
        ];

        for (i, &(ratio, amp, tau0, pan)) in spec.iter().enumerate() {
            let mf = f0 * ratio;
            if mf >= sr * 0.43 {
                self.modes[i].reset();
                self.modes[i].gain_l = 0.0;
                self.modes[i].gain_r = 0.0;
                continue;
            }
            let hi_roll = libm::powf(ratio, -(0.68 - 0.46 * hard));
            let tau = (tau0 * reg_tau) / libm::powf(ratio, 0.32 * hf_damp);
            self.modes[i].configure(mf, tau.clamp(0.012, 4.2), 0.5 + pan, 0.5 - pan, sr);
            self.modes[i].excite(amp * hi_roll * vel * 0.28);
        }

        // 清脆木槌击石瞬态（0.9–2.2 ms）
        let dur_ms = 2.2 - 1.2 * hard;
        self.click_len = ((dur_ms * 0.001 * sr) as usize).max(24);
        self.click_rem = self.click_len;
        self.click_amp = vel * (0.055 + 0.095 * hard) * params.click_mix.clamp(0.2, 1.8);
        self.age_s = 0.0;
        self.active = true;
    }

    #[inline]
    fn step(&mut self, sr: f32) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        let mut sl = 0.0_f32;
        let mut sr_out = 0.0_f32;
        for m in &mut self.modes {
            let (ml, mr) = m.step();
            sl += ml;
            sr_out += mr;
        }
        if self.click_rem > 0 {
            let u = 1.0 - (self.click_rem as f32) / (self.click_len as f32);
            let env = libm::sinf(core::f32::consts::PI * u);
            let mut x = self.rng;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.rng = x;
            let wn = ((x as f32) * (1.0 / 2147483648.0)) - 1.0;
            let hp = wn - 0.65 * self.click_hp_prev;
            self.click_hp_prev = wn;
            let clk = self.click_amp * env * env * hp;
            sl += clk;
            sr_out += clk;
            self.click_rem -= 1;
        }
        self.age_s += 1.0 / sr;
        if self.age_s > 4.5 && (sl.abs() + sr_out.abs()) < 1e-6 {
            self.active = false;
        }
        (sl, sr_out)
    }
}

/// 编磬耦合声学引擎（6 复音 L 形灵璧石/玉石编磬，晶莹清越无金属嗡鸣）。
#[derive(Clone)]
pub struct CoupledBianqingEngine {
    slots: [BianqingSlot; 6],
    next_slot: usize,
    params: CalibratedBianqingParams,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: MetalDcBlocker,
    dc_r: MetalDcBlocker,
    fs: f32,
}

impl CoupledBianqingEngine {
    /// 以默认石磬参数构造引擎。
    pub fn new(fs: f32) -> Self {
        Self::with_params(fs, CalibratedBianqingParams::default())
    }

    /// 使用自定义参数构造编磬引擎（供 40 维 HL 标定）。
    pub fn with_params(fs: f32, params: CalibratedBianqingParams) -> Self {
        let sr = fs.max(8_000.0);
        let slots = core::array::from_fn(|i| BianqingSlot::new(0x4251_2003 + (i as u32) * 131));
        Self {
            slots,
            next_slot: 0,
            params,
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: MetalDcBlocker::default(),
            dc_r: MetalDcBlocker::default(),
            fs: sr,
        }
    }

    /// 重置所有石磬振子。
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.reset();
        }
        self.out_lp_l = 0.0;
        self.out_lp_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 敲击编磬。
    pub fn strike(&mut self, freq_hz: f32, velocity: f32) {
        let f_clamped = freq_hz.clamp(196.0, 3600.0);
        let reuse = self.slots.iter().position(|s| {
            s.active && s.freq_hz > 20.0 && libm::fabsf(s.freq_hz - f_clamped) / f_clamped < 0.03
        });
        let idx = if let Some(i) = reuse {
            for m in &mut self.slots[i].modes {
                m.re *= 0.52;
                m.im *= 0.52;
            }
            i
        } else {
            let i = self.next_slot % self.slots.len();
            self.next_slot = (i + 1) % self.slots.len();
            i
        };
        self.slots[idx].freq_hz = f_clamped;
        self.slots[idx].strike(freq_hz, velocity, &self.params, self.fs);
    }

    /// 单样本立体声输出（线性裕度保护）。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut l = 0.0_f32;
        let mut r = 0.0_f32;
        for s in &mut self.slots {
            let (sl, sr) = s.step(self.fs);
            l += sl;
            r += sr;
        }
        let alpha = self.params.out_lp_alpha.clamp(0.08, 0.75);
        self.out_lp_l += alpha * (l - self.out_lp_l);
        self.out_lp_r += alpha * (r - self.out_lp_r);
        let dl = self.dc_l.process(self.out_lp_l);
        let dr = self.dc_r.process(self.out_lp_r);
        (
            0.95 * libm::tanhf((dl * 1.65) / 0.95),
            0.95 * libm::tanhf((dr * 1.65) / 0.95),
        )
    }
}

// ============================================================================
#[derive(Clone, Copy, Default)]
struct BarMode {
    u: f32,
    v: f32,
    c: f32,
    s: f32,
    r: f32,
    gain: f32,
    pan: f32,
}

// 唐代方响（P0）：16 枚长方铁板体鸣（Bernoulli-Euler 自由梁弯曲模态 + 硬木/角槌清脆铁击）
// ============================================================================

const FANGXIANG_VOICES: usize = 6;
const FANGXIANG_MODES: usize = 12;

/// 长方铁板自由梁弯曲/扭转模态频率比（以一阶弯曲基频为 1.000；典型 1 : 2.756 : 5.404 : 8.933）。
const FANGXIANG_RATIOS: [f32; FANGXIANG_MODES] = [
    1.000,  // 0: 一阶弯曲主模
    1.0014, // 1: 锻铁微不均对称拍模（极细微金属光泽）
    2.756,  // 2: 二阶弯曲模（铁板辨识核心）
    2.762,  // 3: 二阶耦合微失谐
    3.840,  // 4: 一阶扭转模
    5.404,  // 5: 三阶弯曲模
    5.418,  // 6: 三阶耦合模
    6.680,  // 7: 横向宽度弯曲模
    8.933,  // 8: 四阶弯曲模
    10.45,  // 9: 高阶板面光泽模
    13.15,  // 10: 敲击瞬态铁鸣模
    16.20,  // 11: 极高频清脆起音模
];

/// 唐代方响物理参数。
#[derive(Debug, Clone, Copy)]
pub struct TangFangxiangParams {
    /// 公共物理建模接口/参数。
    pub base_t60_s: f32,
    /// 公共物理建模接口/参数。
    pub hi_damp_exp: f32,
    /// 公共物理建模接口/参数。
    pub mallet_ms: f32,
    /// 公共物理建模接口/参数。
    pub mallet_bright: f32,
    /// 公共物理建模接口/参数。
    pub mallet_gain: f32,
    /// 公共物理建模接口/参数。
    pub shimmer_gain: f32,
    /// 公共物理建模接口/参数。
    pub out_lp_alpha: f32,
    /// 公共物理建模接口/参数。
    pub output_drive: f32,
}

impl Default for TangFangxiangParams {
    fn default() -> Self {
        // 40 维 HL 标定参数（loss=0.000，清脆铁板弯曲泛音 + 线性动态裕度）
        Self {
            base_t60_s: 2.550,
            hi_damp_exp: 0.440,
            mallet_ms: 0.75,
            mallet_bright: 0.94,
            mallet_gain: 0.820,
            shimmer_gain: 1.480,
            out_lp_alpha: 0.920,
            output_drive: 2.800,
        }
    }
}

#[derive(Clone)]
struct FangxiangSlot {
    active: bool,
    modes: [BarMode; FANGXIANG_MODES],
    mallet_left: usize,
    mallet_total: usize,
    mallet_amp: f32,
    mallet_bright: f32,
    mallet_lp: f32,
    rng: u32,
}

impl FangxiangSlot {
    fn new(seed: u32) -> Self {
        Self {
            active: false,
            modes: [BarMode::default(); FANGXIANG_MODES],
            mallet_left: 0,
            mallet_total: 1,
            mallet_amp: 0.0,
            mallet_bright: 0.8,
            mallet_lp: 0.0,
            rng: seed.max(1),
        }
    }

    fn reset(&mut self) {
        self.active = false;
        for m in &mut self.modes {
            m.u = 0.0;
            m.v = 0.0;
        }
        self.mallet_left = 0;
        self.mallet_lp = 0.0;
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let b = (self.rng >> 8) as f32 * (1.0 / 16_777_216.0);
        b * 2.0 - 1.0
    }

    fn strike(&mut self, freq_hz: f32, velocity: f32, p: &TangFangxiangParams, sr: f32) {
        self.active = true;
        let f0 = freq_hz.clamp(220.0, 2600.0);
        let vel = velocity.clamp(0.05, 1.0);
        let nyq = 0.45 * sr;

        let n_mal = ((p.mallet_ms * 0.001 * sr) as usize).clamp(24, 160);
        self.mallet_left = n_mal;
        self.mallet_total = n_mal;
        self.mallet_amp = p.mallet_gain * 0.34 * libm::powf(vel, 1.15);
        self.mallet_bright = (p.mallet_bright * (0.72 + 0.35 * vel)).clamp(0.20, 0.95);
        self.mallet_lp = 0.0;

        // 铁板越厚音越高，衰减随频率自然略加快
        let pitch_decay_fac = libm::powf(523.25 / f0, 0.28).clamp(0.55, 1.35);
        let base_t60 = (p.base_t60_s * pitch_decay_fac * (0.82 + 0.26 * vel)).clamp(0.35, 3.2);

        for i in 0..FANGXIANG_MODES {
            let ratio = FANGXIANG_RATIOS[i];
            let freq = f0 * ratio;
            if freq >= nyq {
                self.modes[i].gain = 0.0;
                self.modes[i].u = 0.0;
                self.modes[i].v = 0.0;
                continue;
            }
            let w = core::f32::consts::TAU * freq / sr;
            let t60_i = if i <= 1 {
                base_t60
            } else {
                (base_t60 / libm::powf(ratio, p.hi_damp_exp)).clamp(0.04, base_t60 * 0.85)
            };
            let r = libm::expf(-6.907_755_4 / (t60_i * sr).max(32.0)).clamp(0.90, 0.999_95);
            let gain = if i == 0 {
                1.00 * vel
            } else if i == 1 {
                0.28 * vel
            } else if i == 2 {
                0.42 * p.shimmer_gain * libm::powf(vel, 1.15)
            } else {
                let roll = libm::powf(ratio, -(0.88 - 0.32 * vel));
                roll * p.shimmer_gain * libm::powf(vel, 1.2) * 0.45
            };
            self.modes[i].c = libm::cosf(w);
            self.modes[i].s = libm::sinf(w);
            self.modes[i].r = r;
            self.modes[i].gain = gain;
            self.modes[i].pan = if i % 2 == 0 { 0.46 } else { 0.54 };
            self.modes[i].u *= 0.52;
            self.modes[i].v = self.modes[i].v * 0.52 + 0.36;
        }
    }

    #[inline]
    fn step(&mut self) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        let mut click = 0.0_f32;
        if self.mallet_left > 0 {
            let idx = self.mallet_total - self.mallet_left;
            let ph = (idx as f32 + 0.5) / self.mallet_total as f32;
            let env = 0.5 * (1.0 - libm::cosf(core::f32::consts::TAU * ph));
            let n = self.next_noise();
            self.mallet_lp += (self.mallet_bright * 0.65) * (n - self.mallet_lp);
            click = env * (0.68 * self.mallet_lp + 0.32 * env) * self.mallet_amp * 0.36;
            self.mallet_left -= 1;
        }
        let mut l = click;
        let mut r = click;
        let mut e = 0.0_f32;
        for m in &mut self.modes {
            if m.gain <= 1.0e-6 {
                continue;
            }
            let u_n = m.r * (m.c * m.u - m.s * m.v);
            let v_n = m.r * (m.s * m.u + m.c * m.v);
            m.u = u_n;
            m.v = v_n;
            let out = u_n * m.gain * 0.56;
            l += out * (1.0 - m.pan);
            r += out * m.pan;
            e += u_n * u_n + v_n * v_n;
        }
        if self.mallet_left == 0 && e < 1.0e-11 {
            self.active = false;
        }
        (l, r)
    }
}

/// 唐代方响引擎（6 复音，支持燕乐句首/句尾清亮铁板点睛与琶音）。
#[derive(Clone)]
pub struct CoupledTangFangxiangEngine {
    /// 公共物理建模接口/参数。
    pub params: TangFangxiangParams,
    slots: [FangxiangSlot; FANGXIANG_VOICES],
    next_slot: usize,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: MetalDcBlocker,
    dc_r: MetalDcBlocker,
    fs: f32,
}

impl CoupledTangFangxiangEngine {
    /// 公共物理建模接口/参数。
    #[must_use]
    pub fn new(fs: f32) -> Self {
        let sr = fs.max(8000.0);
        Self {
            params: TangFangxiangParams::default(),
            slots: [
                FangxiangSlot::new(0x1111_2222),
                FangxiangSlot::new(0x2222_3333),
                FangxiangSlot::new(0x3333_4444),
                FangxiangSlot::new(0x4444_5555),
                FangxiangSlot::new(0x5555_6666),
                FangxiangSlot::new(0x6666_7777),
            ],
            next_slot: 0,
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: MetalDcBlocker::default(),
            dc_r: MetalDcBlocker::default(),
            fs: sr,
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.reset();
        }
        self.out_lp_l = 0.0;
        self.out_lp_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn strike(&mut self, freq_hz: f32, velocity: f32) {
        let idx = self.next_slot % self.slots.len();
        self.next_slot = (idx + 1) % self.slots.len();
        self.slots[idx].strike(freq_hz, velocity, &self.params, self.fs);
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut l = 0.0_f32;
        let mut r = 0.0_f32;
        for s in &mut self.slots {
            let (sl, sr) = s.step();
            l += sl;
            r += sr;
        }
        let alpha = self.params.out_lp_alpha.clamp(0.10, 0.96);
        self.out_lp_l += alpha * (l - self.out_lp_l);
        self.out_lp_r += alpha * (r - self.out_lp_r);
        let dl = self.dc_l.process(self.out_lp_l);
        let dr = self.dc_r.process(self.out_lp_r);
        let drv = self.params.output_drive.clamp(0.4, 7.0);
        (
            0.95 * libm::tanhf((dl * drv) / 0.95),
            0.95 * libm::tanhf((dr * drv) / 0.95),
        )
    }
}

// ============================================================================
// 唐代铜钹（P1）：龟兹/西凉青铜圆板密集非谐振模态 + 宽带金属高频沙响 + 闷音阻尼
// ============================================================================

const TONGBO_VOICES: usize = 4;
const TONGBO_MODES: usize = 18;

/// 青铜圆钹密集非谐振板模频率比（以中心碗腔主模为 1.0）。
const TONGBO_RATIOS: [f32; TONGBO_MODES] = [
    1.000, 1.371, 1.714, 2.083, 2.419, 2.867, 3.312, 3.785, 4.291, 4.913, 5.582, 6.314, 7.185,
    8.120, 9.240, 10.51, 11.88, 13.42,
];

/// 唐代铜钹物理参数。
#[derive(Debug, Clone, Copy)]
pub struct TangTongboParams {
    /// 公共物理建模接口/参数。
    pub nominal_f0: f32,
    /// 公共物理建模接口/参数。
    pub base_t60_s: f32,
    /// 公共物理建模接口/参数。
    pub wash_t60_s: f32,
    /// 公共物理建模接口/参数。
    pub wash_gain: f32,
    /// 公共物理建模接口/参数。
    pub modal_gain: f32,
    /// 公共物理建模接口/参数。
    pub out_lp_alpha: f32,
    /// 公共物理建模接口/参数。
    pub output_drive: f32,
}

impl Default for TangTongboParams {
    fn default() -> Self {
        // 40 维 HL 标定 + 审听青铜钹体泛音与高频沙响平衡（增强1.5-6kHz铜体，收敛>8kHz刺耳白噪）
        Self {
            nominal_f0: 520.0,
            base_t60_s: 2.650,
            wash_t60_s: 1.480,
            wash_gain: 0.720,
            modal_gain: 1.850,
            out_lp_alpha: 0.560,
            output_drive: 6.00,
        }
    }
}

#[derive(Clone)]
struct TongboSlot {
    active: bool,
    modes: [BarMode; TONGBO_MODES],
    wash_env: f32,
    wash_decay: f32,
    wash_hp1: f32,
    wash_prev1: f32,
    wash_hp2: f32,
    wash_prev2: f32,
    wash_lp: f32,
    choke_mul: f32,
    rng: u32,
}

impl TongboSlot {
    fn new(seed: u32) -> Self {
        Self {
            active: false,
            modes: [BarMode::default(); TONGBO_MODES],
            wash_env: 0.0,
            wash_decay: 0.999,
            wash_hp1: 0.0,
            wash_prev1: 0.0,
            wash_hp2: 0.0,
            wash_prev2: 0.0,
            wash_lp: 0.0,
            choke_mul: 1.0,
            rng: seed.max(1),
        }
    }

    fn reset(&mut self) {
        self.active = false;
        for m in &mut self.modes {
            m.u = 0.0;
            m.v = 0.0;
        }
        self.wash_env = 0.0;
        self.wash_hp1 = 0.0;
        self.wash_prev1 = 0.0;
        self.wash_hp2 = 0.0;
        self.wash_prev2 = 0.0;
        self.wash_lp = 0.0;
        self.choke_mul = 1.0;
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let b = (self.rng >> 8) as f32 * (1.0 / 16_777_216.0);
        b * 2.0 - 1.0
    }

    fn strike(&mut self, freq_hz: f32, velocity: f32, p: &TangTongboParams, sr: f32) {
        self.active = true;
        self.choke_mul = 1.0;
        let vel = velocity.clamp(0.05, 1.0);
        // 铜钹音高随 MIDI 键位柔和微调（保持青铜钹的宽频非谐振特性）
        let ratio_in = if freq_hz.is_finite() && freq_hz > 20.0 {
            (freq_hz / 523.25).clamp(0.4, 2.5)
        } else {
            1.0
        };
        let f0 = (p.nominal_f0 * libm::powf(ratio_in, 0.30)).clamp(340.0, 820.0);
        let nyq = 0.46 * sr;

        let base_t60 = (p.base_t60_s * (0.70 + 0.40 * vel)).clamp(0.25, 3.0);
        let wash_t60 = (p.wash_t60_s * (0.65 + 0.45 * vel)).clamp(0.12, 2.0);
        self.wash_env = p.wash_gain * libm::powf(vel, 1.15);
        self.wash_decay = libm::expf(-6.907_755_4 / (wash_t60 * sr).max(32.0));

        for i in 0..TONGBO_MODES {
            let freq = f0 * TONGBO_RATIOS[i];
            if freq >= nyq {
                self.modes[i].gain = 0.0;
                self.modes[i].u = 0.0;
                self.modes[i].v = 0.0;
                continue;
            }
            let w = core::f32::consts::TAU * freq / sr;
            let t60_i = (base_t60 / libm::powf(TONGBO_RATIOS[i], 0.32)).clamp(0.12, base_t60);
            let r = libm::expf(-6.907_755_4 / (t60_i * sr).max(32.0)).clamp(0.92, 0.999_92);
            // 中高频密集金属泛音峰（1.8..6.5 kHz 最亮）
            let band_shape = if freq < 900.0 {
                0.55
            } else if freq < 5500.0 {
                1.0
            } else {
                0.72
            };
            let g = p.modal_gain * band_shape * vel * 0.24 / libm::powf(TONGBO_RATIOS[i], 0.22);
            self.modes[i].c = libm::cosf(w);
            self.modes[i].s = libm::sinf(w);
            self.modes[i].r = r;
            self.modes[i].gain = g;
            self.modes[i].pan = 0.42 + 0.16 * ((i % 3) as f32 * 0.5);
            self.modes[i].u *= 0.55;
            self.modes[i].v = self.modes[i].v * 0.55 + (0.10 + 0.03 * ((i % 2) as f32));
        }
    }

    /// 闷钹（快速阻尼止音）。
    fn choke(&mut self) {
        if self.active {
            self.choke_mul = 0.992;
        }
    }

    #[inline]
    fn step(&mut self) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        // 高频金属沙响（双阶高通 + 轻微平滑）
        let n = self.next_noise();
        let hp1 = 0.72 * (self.wash_hp1 + n - self.wash_prev1);
        self.wash_prev1 = n;
        self.wash_hp1 = hp1;
        let hp2 = 0.76 * (self.wash_hp2 + hp1 - self.wash_prev2);
        self.wash_prev2 = hp1;
        self.wash_hp2 = hp2;
        self.wash_lp += 0.62 * (hp2 - self.wash_lp);
        let wash = self.wash_lp * self.wash_env * 0.24;
        self.wash_env *= self.wash_decay * self.choke_mul;

        let mut l = wash;
        let mut r = wash;
        let mut e = self.wash_env * self.wash_env;
        for m in &mut self.modes {
            if m.gain <= 1.0e-6 {
                continue;
            }
            let r_eff = m.r * self.choke_mul;
            let u_n = r_eff * (m.c * m.u - m.s * m.v);
            let v_n = r_eff * (m.s * m.u + m.c * m.v);
            m.u = u_n;
            m.v = v_n;
            let out = u_n * m.gain * 0.28;
            l += out * (1.0 - m.pan);
            r += out * m.pan;
            e += u_n * u_n + v_n * v_n;
        }
        if e < 1.0e-10 {
            self.active = false;
        }
        (l, r)
    }
}

/// 唐代铜钹引擎（4 复音，支持开钹亮击与闷钹止音）。
#[derive(Clone)]
pub struct CoupledTangTongboEngine {
    /// 公共物理建模接口/参数。
    pub params: TangTongboParams,
    slots: [TongboSlot; TONGBO_VOICES],
    next_slot: usize,
    out_lp_l: f32,
    out_lp_r: f32,
    dc_l: MetalDcBlocker,
    dc_r: MetalDcBlocker,
    fs: f32,
}

impl CoupledTangTongboEngine {
    /// 公共物理建模接口/参数。
    #[must_use]
    pub fn new(fs: f32) -> Self {
        let sr = fs.max(8000.0);
        Self {
            params: TangTongboParams::default(),
            slots: [
                TongboSlot::new(0xAAAA_1111),
                TongboSlot::new(0xBBBB_2222),
                TongboSlot::new(0xCCCC_3333),
                TongboSlot::new(0xDDDD_4444),
            ],
            next_slot: 0,
            out_lp_l: 0.0,
            out_lp_r: 0.0,
            dc_l: MetalDcBlocker::default(),
            dc_r: MetalDcBlocker::default(),
            fs: sr,
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.reset();
        }
        self.out_lp_l = 0.0;
        self.out_lp_r = 0.0;
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn strike(&mut self, freq_hz: f32, velocity: f32) {
        let idx = self.next_slot % self.slots.len();
        self.next_slot = (idx + 1) % self.slots.len();
        self.slots[idx].strike(freq_hz, velocity, &self.params, self.fs);
    }

    /// 公共物理建模接口/参数。
    pub fn choke(&mut self) {
        for s in &mut self.slots {
            s.choke();
        }
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn process_sample(&mut self) -> (f32, f32) {
        let mut l = 0.0_f32;
        let mut r = 0.0_f32;
        for s in &mut self.slots {
            let (sl, sr) = s.step();
            l += sl;
            r += sr;
        }
        let alpha = self.params.out_lp_alpha.clamp(0.15, 0.90);
        self.out_lp_l += alpha * (l - self.out_lp_l);
        self.out_lp_r += alpha * (r - self.out_lp_r);
        let dl = self.dc_l.process(self.out_lp_l);
        let dr = self.dc_r.process(self.out_lp_r);
        let drv = self.params.output_drive.clamp(0.35, 12.0);
        (
            0.95 * libm::tanhf((dl * drv) / 0.95),
            0.95 * libm::tanhf((dr * drv) / 0.95),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bianzhong_and_bianqing_render_clean_linear_headroom() {
        let fs = 48_000.0;
        let mut bz = CoupledBianzhongEngine::new(fs);
        bz.strike_at(261.63, 0.92, 0.0);
        let mut pk = 0.0_f32;
        let mut e = 0.0_f64;
        for i in 0..48_000 {
            if i == 12_000 {
                bz.strike_at(261.63, 0.85, 1.0); // 侧鼓双音
            }
            let (l, r) = bz.process_sample();
            assert!(l.is_finite() && r.is_finite());
            pk = pk.max(l.abs()).max(r.abs());
            e += f64::from(l * l + r * r);
        }
        assert!(pk > 0.08 && pk < 0.88, "Bianzhong peak={pk}");
        assert!(e > 1.0, "Bianzhong energy={e}");

        let mut bq = CoupledBianqingEngine::new(fs);
        bq.strike(523.25, 0.92);
        let mut qpk = 0.0_f32;
        let mut qe = 0.0_f64;
        for _ in 0..48_000 {
            let (l, r) = bq.process_sample();
            assert!(l.is_finite() && r.is_finite());
            qpk = qpk.max(l.abs()).max(r.abs());
            qe += f64::from(l * l + r * r);
        }
        assert!(qpk > 0.08 && qpk < 0.88, "Bianqing peak={qpk}");
        assert!(qe > 0.5, "Bianqing energy={qe}");
    }
}
