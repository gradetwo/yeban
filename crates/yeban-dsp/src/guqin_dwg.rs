//! # 古琴数字波导物理建模声部（Digital Waveguide）
//!
//! 参考 Penttinen et al. (2006) 与开源 `pluck.py` 的核心架构：
//! - 3 阶 Lagrange 分数延迟线（支持无品连续滑音、吟猱揉弦，实时相位延迟补偿）；
//! - 单极点频率相关阻尼损耗滤波器（`t60 ≈ 7 s` 丝弦长余韵，高音自然缩短）；
//! - 一阶全通刚性色散滤波器（模拟丝弦/钢尼龙弦真实非谐性）；
//! - 拨弦位置梳状滤波器 + 频谱整形三角形位移激励（软硬随力度与亮度平滑变化）；
//! - 滑音/揉弦速度驱动的动态丝弦摩擦噪声（`900–4500 Hz`）；
//! - 平行二阶带通琴体共振滤波器组（低频松沉 + 中频通透歌唱，避免闷声与皮鼓感）。
//!
//! 全程零堆分配、纯 `libm`、无 `unsafe`。

/// 2 的幂次波导延迟环长度（48 kHz 下最低支持约 24 Hz）。
const DWG_BUF_LEN: usize = 2048;
/// 环缓冲索引掩码。
const DWG_BUF_MASK: usize = DWG_BUF_LEN - 1;
/// 激励缓冲最大长度（涵盖 48 kHz 下最低约 42 Hz 的完整周期）。
const EXC_MAX_LEN: usize = 1280;
/// 琴体共振带通滤波器数量。
const BODY_MODES: usize = 5;

/// 轻量化双二阶滤波器（Direct Form II Transposed）。
#[derive(Debug, Clone, Copy)]
struct DwgBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl DwgBiquad {
    const fn identity() -> Self {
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

    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    fn set_lowpass(&mut self, sr: f32, freq_hz: f32, q: f32) {
        let fc = freq_hz.clamp(20.0, sr * 0.46);
        let w0 = core::f32::consts::TAU * fc / sr;
        let cos_w = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * q.max(0.1));
        let a0_inv = 1.0 / (1.0 + alpha);
        self.b0 = ((1.0 - cos_w) * 0.5) * a0_inv;
        self.b1 = (1.0 - cos_w) * a0_inv;
        self.b2 = self.b0;
        self.a1 = (-2.0 * cos_w) * a0_inv;
        self.a2 = (1.0 - alpha) * a0_inv;
    }

    fn set_highpass(&mut self, sr: f32, freq_hz: f32, q: f32) {
        let fc = freq_hz.clamp(15.0, sr * 0.45);
        let w0 = core::f32::consts::TAU * fc / sr;
        let cos_w = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * q.max(0.1));
        let a0_inv = 1.0 / (1.0 + alpha);
        self.b0 = ((1.0 + cos_w) * 0.5) * a0_inv;
        self.b1 = (-(1.0 + cos_w)) * a0_inv;
        self.b2 = self.b0;
        self.a1 = (-2.0 * cos_w) * a0_inv;
        self.a2 = (1.0 - alpha) * a0_inv;
    }

    fn set_bandpass(&mut self, sr: f32, freq_hz: f32, q: f32) {
        let fc = freq_hz.clamp(25.0, sr * 0.46);
        let w0 = core::f32::consts::TAU * fc / sr;
        let cos_w = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * q.max(0.1));
        let a0_inv = 1.0 / (1.0 + alpha);
        self.b0 = alpha * a0_inv;
        self.b1 = 0.0;
        self.b2 = -alpha * a0_inv;
        self.a1 = (-2.0 * cos_w) * a0_inv;
        self.a2 = (1.0 - alpha) * a0_inv;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        let z1 = self.b1 * x - self.a1 * y + self.z2;
        let z2 = self.b2 * x - self.a2 * y;
        self.z1 = if z1.abs() < 1e-24 { 0.0 } else { z1 };
        self.z2 = if z2.abs() < 1e-24 { 0.0 } else { z2 };
        y
    }
}

/// 一阶全通滤波器相位延迟（样本数），`H(z) = (a + z^-1) / (1 + a*z^-1)`。
#[inline]
fn allpass_phase_delay(a: f32, freq_hz: f32, sr: f32) -> f32 {
    let w = core::f32::consts::TAU * freq_hz.max(10.0) / sr;
    let cw = libm::cosf(w);
    let sw = libm::sinf(w);
    // num = (a + cw) - j*sw, den = (1 + a*cw) - j*(a*sw)
    let nr = a + cw;
    let ni = -sw;
    let dr = 1.0 + a * cw;
    let di = -a * sw;
    let re = nr * dr + ni * di;
    let im = ni * dr - nr * di;
    let mut ph = libm::atan2f(im, re);
    if ph > 0.0 {
        ph -= core::f32::consts::TAU;
    }
    (-ph / w).max(0.0)
}

/// 单极点低通滤波器相位延迟（样本数），`H(z) = (1 - p) / (1 - p*z^-1)`。
#[inline]
fn onepole_phase_delay(p: f32, freq_hz: f32, sr: f32) -> f32 {
    let w = core::f32::consts::TAU * freq_hz.max(10.0) / sr;
    let cw = libm::cosf(w);
    let sw = libm::sinf(w);
    let dr = 1.0 - p * cw;
    let di = p * sw;
    let ph = -libm::atan2f(di, dr);
    (-ph / w).max(0.0)
}

#[inline]
fn smoothstep(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// 古琴数字波导单声部（支持 S 型走手滑音、绰注/掐起/退复技法、每周期有机吟猱、丝弦摩擦噪声与通透琴体共鸣）。
#[derive(Debug, Clone)]
pub struct GuqinDwgVoice {
    sr: f32,
    active: bool,
    gate: bool,
    buf: [f32; DWG_BUF_LEN],
    write_pos: usize,
    lp_state: f32,
    ap_x1: f32,
    ap_y1: f32,
    ap_coeff: f32,
    damp_p: f32,
    loop_gain: f32,
    current_midi: f32,
    target_midi: f32,
    last_midi: f32,
    slide_start_midi: f32,
    slide_elapsed_sec: f32,
    slide_dur_sec: f32,
    slide_hold_frac: f32,
    slide_active: bool,
    pending_grace: Option<(f32, f32)>,
    // 掐起/打音与退复/回滑技法状态
    tap_active: bool,
    tap_semis: f32,
    tap_elapsed_sec: f32,
    tap_dur_sec: f32,
    turn_active: bool,
    turn_dip_semis: f32,
    turn_elapsed_sec: f32,
    turn_dur_sec: f32,
    // 每周期有机微抖动吟猱揉弦
    vib_phase: f32,
    vib_rate_hz: f32,
    vib_depth_semi: f32,
    vib_delay_samples: u32,
    elapsed_samples: u32,
    post_slide_samples: u32,
    vib_cycle_depth_mul: f32,
    vib_cycle_rate_mul: f32,
    vib_depth_smooth: f32,
    vib_rate_smooth: f32,
    // 实时 MIDI CC 表达缩放
    expr_target: f32,
    expr_smooth: f32,
    vib_scale_target: f32,
    vib_scale_smooth: f32,
    porta_scale: f32,
    scoop_env: f32,
    scoop_decay: f32,
    vel: f32,
    t60_sec: f32,
    exc_buf: [f32; EXC_MAX_LEN],
    exc_len: usize,
    exc_pos: usize,
    rel_env: f32,
    rel_coeff: f32,
    // 丝弦滑动摩擦噪声、指/甲拨弦瞬态、桐木拍板瞬态与琴体滤波器组
    rng: u32,
    slide_bp: DwgBiquad,
    slide_env_lp: f32,
    pluck_click_bp: DwgBiquad,
    pluck_click_env: f32,
    pluck_click_decay: f32,
    wood_tap_bp: DwgBiquad,
    wood_tap_env: f32,
    wood_tap_decay: f32,
    dc_hp: DwgBiquad,
    body_bp: [DwgBiquad; BODY_MODES],
    body_gain: [f32; BODY_MODES],
    body_mix: f32,
    // 柔和能量估计（用于滑音防突变与尾音自动停机）
    out_rms_lp: f32,
    // 同弦重拨防爆音 C0 连续性消咔状态（消除活跃波导清零时的单样本阶跃啪声）
    last_out: f32,
    declick_offset: f32,
    declick_coeff: f32,
}

impl Default for GuqinDwgVoice {
    fn default() -> Self {
        Self::new()
    }
}

impl GuqinDwgVoice {
    /// 构造空闲古琴数字波导声部。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            sr: 48_000.0,
            active: false,
            gate: false,
            buf: [0.0; DWG_BUF_LEN],
            write_pos: 0,
            lp_state: 0.0,
            ap_x1: 0.0,
            ap_y1: 0.0,
            ap_coeff: -0.05,
            damp_p: 0.30,
            loop_gain: 0.999,
            current_midi: 38.0,
            target_midi: 38.0,
            last_midi: 38.0,
            slide_start_midi: 38.0,
            slide_elapsed_sec: 0.0,
            slide_dur_sec: 0.09,
            slide_hold_frac: 0.0,
            slide_active: false,
            pending_grace: None,
            tap_active: false,
            tap_semis: 2.0,
            tap_elapsed_sec: 0.0,
            tap_dur_sec: 0.048,
            turn_active: false,
            turn_dip_semis: -1.5,
            turn_elapsed_sec: 0.0,
            turn_dur_sec: 0.22,
            vib_phase: 0.0,
            vib_rate_hz: 3.8,
            vib_depth_semi: 0.08,
            vib_delay_samples: 18_000,
            elapsed_samples: 0,
            post_slide_samples: 0,
            vib_cycle_depth_mul: 1.0,
            vib_cycle_rate_mul: 1.0,
            vib_depth_smooth: 1.0,
            vib_rate_smooth: 1.0,
            expr_target: 1.0,
            expr_smooth: 1.0,
            vib_scale_target: 1.0,
            vib_scale_smooth: 1.0,
            porta_scale: 1.0,
            scoop_env: 0.0,
            scoop_decay: 0.998,
            vel: 0.8,
            t60_sec: 7.0,
            exc_buf: [0.0; EXC_MAX_LEN],
            exc_len: 0,
            exc_pos: 0,
            rel_env: 1.0,
            rel_coeff: 0.9995,
            rng: 0x5A17_9C3B,
            slide_bp: DwgBiquad::identity(),
            slide_env_lp: 0.0,
            pluck_click_bp: DwgBiquad::identity(),
            pluck_click_env: 0.0,
            pluck_click_decay: 0.992,
            wood_tap_bp: DwgBiquad::identity(),
            wood_tap_env: 0.0,
            wood_tap_decay: 0.996,
            dc_hp: DwgBiquad::identity(),
            body_bp: [DwgBiquad::identity(); BODY_MODES],
            body_gain: [0.0; BODY_MODES],
            body_mix: 0.34,
            out_rms_lp: 0.0,
            last_out: 0.0,
            declick_offset: 0.0,
            declick_coeff: 0.988,
        }
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        ((x >> 8) as f32) * (1.0 / 8_388_608.0) - 1.0
    }

    fn configure_body(&mut self, sr: f32) {
        // 52 Hz 轻柔高通去直流，保留散音浑厚木韵与完整基频
        self.dc_hp.set_highpass(sr, 52.0, 0.62);
        // 走手丝弦摩擦带通（2150 Hz 温润丝质擦弦感）
        self.slide_bp.set_bandpass(sr, 2150.0, 0.90);
        // 温润指肉/轻甲触弦瞬态（2050 Hz 柔润丝弦起音）与桐木面板轻叩共鸣（275 Hz）
        self.pluck_click_bp.set_bandpass(sr, 2050.0, 1.45);
        self.wood_tap_bp.set_bandpass(sr, 275.0, 1.35);
        // 真实仲尼式桐木/梓木大漆琴箱多模态共振（松沉低频气腔 + 温润桐木面板 + 柔润木腹）
        let specs: [(f32, f32, f32); BODY_MODES] = [
            (138.0, 1.4, 0.62),
            (265.0, 1.35, 0.86),
            (520.0, 1.3, 0.70),
            (1140.0, 1.25, 0.42),
            (2180.0, 1.2, 0.22),
        ];
        for (i, &(hz, q, g)) in specs.iter().enumerate() {
            self.body_bp[i].set_bandpass(sr, hz, q);
            self.body_gain[i] = g;
        }
        self.body_mix = 0.38;
    }

    fn build_excitation(&mut self, f0: f32, vel: f32, pos: f32, bright: f32) {
        let period = (self.sr / f0.max(40.0)).round() as usize;
        let n = period.clamp(16, EXC_MAX_LEN);
        self.exc_len = n;
        self.exc_pos = 0;

        let k = ((pos * n as f32).round() as usize).clamp(1, n - 1);
        let mut mean = 0.0_f32;
        for (i, slot) in self.exc_buf.iter_mut().enumerate().take(n) {
            let tri = if i < k {
                i as f32 / k as f32
            } else {
                1.0 - (i - k) as f32 / (n - k).max(1) as f32
            };
            *slot = tri;
            mean += tri;
        }
        mean /= n as f32;

        // 三角初始位移 + 克制指肉触弦激励噪声（温润古朴，避免金属钢丝刺耳颗粒）
        let noise_amt = 0.0052 * (0.50 + 0.70 * vel);
        let mut exc_hp = DwgBiquad::identity();
        exc_hp.set_highpass(self.sr, 80.0, 0.60);
        for i in 0..n {
            let nz = self.next_noise() * noise_amt;
            self.exc_buf[i] = exc_hp.process((self.exc_buf[i] - mean) + nz);
        }

        // 丝弦温润二阶低通频谱整形（保留指肉圆润泛音与适度甲触光泽，杜绝羽管键琴金属感）
        let fc = (1350.0 + 4_400.0 * bright * libm::powf(vel, 1.15)).clamp(1100.0, self.sr * 0.34);
        let mut lp = DwgBiquad::identity();
        lp.set_lowpass(self.sr, fc, 0.66);
        for slot in self.exc_buf.iter_mut().take(n) {
            *slot = lp.process(*slot);
        }

        // 拨弦位置梳状滤波 + 自然指肉起音淡入（消除金属咔哒瞬态）
        let d = k;
        let mut max_abs = 1e-6_f32;
        let mut temp = [0.0_f32; EXC_MAX_LEN];
        let fade_in = (n / 6).clamp(6, 26);
        for i in 0..n {
            let mut v = self.exc_buf[i];
            if i >= d {
                v -= self.exc_buf[i - d] * 0.48;
            }
            if i < fade_in {
                let t = i as f32 / fade_in as f32;
                v *= 0.5 - 0.5 * libm::cosf(core::f32::consts::PI * t);
            }
            temp[i] = v;
            max_abs = max_abs.max(v.abs());
        }
        let inv = 0.78 * vel / max_abs;
        for i in 0..n {
            self.exc_buf[i] = temp[i] * inv;
        }
    }

    /// 触发古琴音符；`legato = true` 时保留弦能量并平滑滑音（触发动态丝弦摩擦声）。
    #[allow(clippy::too_many_arguments)]
    pub fn note_on_hz(
        &mut self,
        sample_rate: f32,
        f0_hz: f32,
        velocity_norm: f32,
        legato: bool,
        portamento_ms: f32,
        vib_rate_hz: f32,
        vib_depth_cents: f32,
        vib_delay_ms: f32,
    ) {
        let sr = sample_rate.max(crate::MIN_SAMPLE_RATE);
        let sr_changed = (self.sr - sr).abs() > 0.5;
        self.sr = sr;
        if sr_changed || self.body_gain[0] == 0.0 {
            self.configure_body(sr);
        }

        let f0 = f0_hz.clamp(48.0, sr * 0.25);
        let vel = velocity_norm.clamp(0.05, 1.0);
        let midi = 69.0 + 12.0 * libm::log2f(f0 / 440.0);
        self.vel = vel;
        self.target_midi = midi;

        let grace = self.pending_grace.take();
        self.vib_rate_hz = vib_rate_hz.clamp(1.0, 8.0);
        self.vib_depth_semi = (vib_depth_cents / 100.0).clamp(0.0, 0.45);
        self.vib_delay_samples = (vib_delay_ms.max(80.0) * 0.001 * sr) as u32;
        self.tap_active = false;
        self.turn_active = false;

        // 丝弦古琴自然高频阻尼：起音清透而高频泛音迅速融化为松沉苍古的木腔余韵
        let t60 = 5.6 * libm::powf(220.0 / f0.max(48.0), 0.38);
        self.t60_sec = t60.clamp(1.5, 7.2);
        self.damp_p = (0.148 + 0.088 * (1.0 - vel)).clamp(0.125, 0.275);
        self.ap_coeff = -0.058;
        self.loop_gain = libm::powf(10.0, -3.0 / (self.t60_sec * f0)).clamp(0.95, 0.9997);
        self.rel_coeff = libm::expf(-6.9 / (0.34 * sr));

        let r1 = self.next_noise();
        let r2 = self.next_noise();
        self.vib_cycle_depth_mul = (1.0 + 0.18 * r1).clamp(0.80, 1.18);
        self.vib_cycle_rate_mul = (1.0 + 0.12 * r2).clamp(0.87, 1.14);

        if !legato || !self.active {
            if self.active && self.last_out.abs() > 1e-5 {
                // 保留旧余韵瞬时振幅并以 ~2 ms 指数平滑过渡到新拨弦，杜绝单样本阶跃“咔/啪”声
                self.declick_offset = self.last_out;
                self.declick_coeff = libm::expf(-1.0 / (0.0020 * sr));
            }
            self.buf.fill(0.0);
            self.write_pos = 0;
            self.lp_state = 0.0;
            self.ap_x1 = 0.0;
            self.ap_y1 = 0.0;
            self.slide_env_lp = 0.0;
            self.dc_hp.reset();
            self.slide_bp.reset();
            self.pluck_click_bp.reset();
            self.wood_tap_bp.reset();
            self.pluck_click_env = 0.058 * (0.35 + 0.65 * vel * vel);
            self.pluck_click_decay = libm::expf(-1.0 / (0.0036 * sr));
            self.wood_tap_env = 0.068 * (0.40 + 0.60 * vel);
            self.wood_tap_decay = libm::expf(-1.0 / (0.0105 * sr));
            for b in &mut self.body_bp {
                b.reset();
            }
            self.vib_phase = 0.0;
            self.elapsed_samples = 0;
            self.post_slide_samples = 0;
            self.vib_depth_smooth = self.vib_cycle_depth_mul;
            self.vib_rate_smooth = self.vib_cycle_rate_mul;
            self.rel_env = 1.0;
            self.out_rms_lp = 0.1;
            self.rng = (f0.to_bits() ^ ((vel * 1000.0) as u32) | 1).wrapping_mul(0x9E37_79B9) | 1;

            if let Some((g_semis, g_ms)) = grace {
                // 古琴绰/注滑音：从倚音起振并以 S 型走手滑向本音
                let start_midi = (midi + g_semis.clamp(-7.0, 7.0)).clamp(24.0, 96.0);
                let start_f0 = 440.0 * libm::powf(2.0, (start_midi - 69.0) / 12.0);
                self.current_midi = start_midi;
                self.last_midi = start_midi;
                self.slide_start_midi = start_midi;
                self.slide_elapsed_sec = 0.0;
                self.slide_dur_sec = (g_ms * 0.001 * self.porta_scale).clamp(0.04, 0.34);
                self.slide_hold_frac = if g_semis.abs() >= 1.5 { 0.12 } else { 0.04 };
                self.slide_active = true;
                self.scoop_env = 0.0;
                self.build_excitation(start_f0.clamp(48.0, sr * 0.25), vel, 0.135, 0.80);
            } else {
                self.current_midi = midi;
                self.last_midi = midi;
                self.slide_start_midi = midi;
                self.slide_active = false;
                self.scoop_env = 1.0;
                self.scoop_decay = libm::expf(-1.0 / (0.045 * sr));
                self.build_excitation(f0, vel, 0.135, 0.80);
            }
        } else {
            // 走手连奏滑音：保持波导延迟环能量，启用对数音高 S 型加减速走手滑音
            self.scoop_env = 0.0;
            self.rel_env = 1.0;
            self.post_slide_samples = 0;
            if let Some((g_semis, g_ms)) = grace {
                let start_midi = (midi + g_semis.clamp(-7.0, 7.0)).clamp(24.0, 96.0);
                self.current_midi = start_midi;
                self.slide_start_midi = start_midi;
                self.slide_elapsed_sec = 0.0;
                self.slide_dur_sec = (g_ms * 0.001 * self.porta_scale).clamp(0.04, 0.34);
                self.slide_hold_frac = 0.10;
                self.slide_active = true;
            } else {
                let interval = (midi - self.current_midi).abs();
                if interval >= 0.05 {
                    self.slide_start_midi = self.current_midi;
                    self.slide_elapsed_sec = 0.0;
                    let base_sec =
                        (portamento_ms.max(20.0) * 0.001 * self.porta_scale).clamp(0.03, 0.36);
                    let dist_scale = (0.78 + 0.12 * interval).clamp(0.80, 1.65);
                    self.slide_dur_sec = (base_sec * dist_scale).clamp(0.04, 0.38);
                    self.slide_hold_frac = 0.0;
                    self.slide_active = true;
                } else {
                    self.slide_active = false;
                }
            }
        }

        self.gate = true;
        self.active = true;
    }

    /// 触发平滑止音释放。
    #[inline]
    pub fn note_off(&mut self) {
        self.gate = false;
    }

    /// 为下一次拨弦预置“绰/注”滑音（`grace_semis < 0` 为上行绰音，`> 0` 为下行注音）。
    #[inline]
    pub fn set_next_grace_slide(&mut self, grace_semis: f32, grace_ms: f32) {
        self.pending_grace = Some((grace_semis.clamp(-7.0, 7.0), grace_ms.clamp(35.0, 260.0)));
    }

    /// 在当前余韵中触发一次左手“掐起/打音”（清脆上邻音轻击回落）。
    #[inline]
    pub fn trigger_finger_tap(&mut self, semis: f32, dur_ms: f32) {
        if !self.active {
            return;
        }
        self.tap_semis = semis.clamp(0.5, 5.0);
        self.tap_dur_sec = (dur_ms * 0.001).clamp(0.025, 0.095);
        self.tap_elapsed_sec = 0.0;
        self.tap_active = true;
    }

    /// 在当前余韵尾段触发一次“退复/回滑音”。
    #[inline]
    pub fn trigger_tail_turn(&mut self, dip_semis: f32, dur_ms: f32) {
        if !self.active {
            return;
        }
        self.turn_dip_semis = if dip_semis.abs() < 0.2 {
            -1.5
        } else {
            dip_semis.clamp(-4.0, 4.0)
        };
        self.turn_dur_sec = (dur_ms * 0.001).clamp(0.10, 0.38);
        self.turn_elapsed_sec = 0.0;
        self.turn_active = true;
    }

    /// 实时调节表达动态倍率（MIDI CC11 映射）。
    #[inline]
    pub fn set_expression(&mut self, scale: f32) {
        self.expr_target = scale.clamp(0.20, 1.30);
    }

    /// 实时调节吟猱揉弦深度倍率（MIDI CC1 映射）。
    #[inline]
    pub fn set_vibrato_scale(&mut self, scale: f32) {
        self.vib_scale_target = scale.clamp(0.0, 2.0);
    }

    /// 实时调节走手滑音时长倍率（MIDI CC5 映射）。
    #[inline]
    pub fn set_portamento_scale(&mut self, scale: f32) {
        self.porta_scale = scale.clamp(0.40, 2.40);
    }

    /// 立即清空声部状态。
    #[inline]
    pub fn reset(&mut self) {
        self.active = false;
        self.gate = false;
        self.slide_active = false;
        self.tap_active = false;
        self.turn_active = false;
        self.pending_grace = None;
    }

    /// 当前声部是否仍在发声。
    #[inline]
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 逐样本生成单声道物理建模输出（零分配）。
    #[inline]
    pub fn next_sample(&mut self) -> f32 {
        if !self.active {
            return 0.0;
        }

        // 1. S 型走手滑音 + 掐起/退复技法 + 每周期有机吟猱揉弦
        let inv_sr = 1.0 / self.sr;
        let cc_k = (26.0 * inv_sr).clamp(0.0002, 0.05);
        self.expr_smooth += (self.expr_target - self.expr_smooth) * cc_k;
        self.vib_scale_smooth += (self.vib_scale_target - self.vib_scale_smooth) * cc_k;

        let mut slide_vel_env = 0.0_f32;
        if self.slide_active {
            self.slide_elapsed_sec += inv_sr;
            let raw_u = (self.slide_elapsed_sec / self.slide_dur_sec.max(0.01)).clamp(0.0, 1.0);
            let hold = self.slide_hold_frac.clamp(0.0, 0.35);
            let glide_u = if raw_u <= hold {
                0.0
            } else {
                ((raw_u - hold) / (1.0 - hold)).clamp(0.0, 1.0)
            };
            let s = smoothstep(glide_u);
            self.current_midi =
                self.slide_start_midi + (self.target_midi - self.slide_start_midi) * s;
            slide_vel_env = 4.0 * glide_u * (1.0 - glide_u);
            if raw_u >= 0.82 {
                self.post_slide_samples = self.post_slide_samples.saturating_add(1);
            }
            if raw_u >= 1.0 {
                self.current_midi = self.target_midi;
                self.slide_active = false;
            }
        } else {
            self.current_midi = self.target_midi;
            self.post_slide_samples = self.post_slide_samples.saturating_add(1);
        }

        let mut tap_semis = 0.0_f32;
        let mut ornament_vib_duck = 1.0_f32;
        if self.tap_active {
            self.tap_elapsed_sec += inv_sr;
            let u = (self.tap_elapsed_sec / self.tap_dur_sec.max(0.015)).clamp(0.0, 1.0);
            let shape = if u < 0.22 {
                smoothstep(u / 0.22)
            } else if u < 0.48 {
                1.0
            } else {
                1.0 - smoothstep((u - 0.48) / 0.52)
            };
            tap_semis = self.tap_semis * shape;
            ornament_vib_duck *= 1.0 - 0.85 * shape;
            if u >= 1.0 {
                self.tap_active = false;
            }
        }

        let mut turn_semis = 0.0_f32;
        if self.turn_active {
            self.turn_elapsed_sec += inv_sr;
            let u = (self.turn_elapsed_sec / self.turn_dur_sec.max(0.06)).clamp(0.0, 1.0);
            let shape = if u < 0.55 {
                smoothstep(u / 0.55)
            } else {
                1.0 - 0.45 * smoothstep((u - 0.55) / 0.45)
            };
            turn_semis = self.turn_dip_semis * shape;
            ornament_vib_duck *= 1.0 - 0.78 * smoothstep(u);
            if u >= 1.0 {
                self.turn_active = false;
            }
        }

        self.scoop_env *= self.scoop_decay;
        self.elapsed_samples = self.elapsed_samples.saturating_add(1);
        let vib_ramp = if self.post_slide_samples > self.vib_delay_samples {
            smoothstep(
                ((self.post_slide_samples - self.vib_delay_samples) as f32 / (0.42 * self.sr))
                    .min(1.0),
            )
        } else {
            0.0
        } * (1.0 - 0.90 * slide_vel_env)
            * ornament_vib_duck;

        let vib_k = (12.0 * inv_sr).clamp(0.0001, 0.05);
        self.vib_depth_smooth += (self.vib_cycle_depth_mul - self.vib_depth_smooth) * vib_k;
        self.vib_rate_smooth += (self.vib_cycle_rate_mul - self.vib_rate_smooth) * vib_k;

        self.vib_phase += core::f32::consts::TAU * self.vib_rate_hz * self.vib_rate_smooth * inv_sr;
        if self.vib_phase > core::f32::consts::TAU {
            self.vib_phase -= core::f32::consts::TAU;
            let rd = self.next_noise();
            let rr = self.next_noise();
            self.vib_cycle_depth_mul = (1.0 + 0.18 * rd).clamp(0.80, 1.18);
            self.vib_cycle_rate_mul = (1.0 + 0.12 * rr).clamp(0.87, 1.14);
        }
        let midi_now = self.current_midi - 0.06 * self.scoop_env
            + tap_semis
            + turn_semis
            + self.vib_depth_semi
                * vib_ramp
                * self.vib_depth_smooth
                * self.vib_scale_smooth
                * libm::sinf(self.vib_phase);
        let f_now = 440.0 * libm::powf(2.0, (midi_now - 69.0) / 12.0);
        let slide_speed = (midi_now - self.last_midi).abs() * self.sr;
        self.last_midi = midi_now;

        // 2. 相位延迟补偿后的总分数延迟长度
        let comp = onepole_phase_delay(self.damp_p, f_now, self.sr)
            + allpass_phase_delay(self.ap_coeff, f_now, self.sr);
        let delay = (self.sr / f_now.max(40.0) - comp).clamp(4.0, (DWG_BUF_LEN - 6) as f32);

        // 3. 3 阶 Lagrange 分数延迟读取
        let r = self.write_pos as f32 - delay;
        let ri = libm::floorf(r) as isize;
        let fr = r - ri as f32;
        let x0 = self.buf[(ri - 1).rem_euclid(DWG_BUF_LEN as isize) as usize];
        let x1 = self.buf[ri.rem_euclid(DWG_BUF_LEN as isize) as usize];
        let x2 = self.buf[(ri + 1).rem_euclid(DWG_BUF_LEN as isize) as usize];
        let x3 = self.buf[(ri + 2).rem_euclid(DWG_BUF_LEN as isize) as usize];
        let c0 = -fr * (fr - 1.0) * (fr - 2.0) * (1.0 / 6.0);
        let c1 = (fr + 1.0) * (fr - 1.0) * (fr - 2.0) * 0.5;
        let c2 = -(fr + 1.0) * fr * (fr - 2.0) * 0.5;
        let c3 = (fr + 1.0) * fr * (fr - 1.0) * (1.0 / 6.0);
        let v = c0 * x0 + c1 * x1 + c2 * x2 + c3 * x3;

        // 4. 损耗低通 + 一阶全通刚性色散
        self.lp_state = (1.0 - self.damp_p) * v + self.damp_p * self.lp_state;
        if self.lp_state.abs() < 1e-24 {
            self.lp_state = 0.0;
        }
        let s_in = self.lp_state * self.loop_gain;
        let ap_out = self.ap_coeff * s_in + self.ap_x1 - self.ap_coeff * self.ap_y1;
        self.ap_x1 = s_in;
        self.ap_y1 = if ap_out.abs() < 1e-24 { 0.0 } else { ap_out };

        // 5. 注入频谱整形激励脉冲
        let exc = if self.exc_pos < self.exc_len {
            let e = self.exc_buf[self.exc_pos];
            self.exc_pos += 1;
            e
        } else {
            0.0
        };
        let mut string_out = exc + self.ap_y1;
        // 安全防发散钳位
        string_out = string_out.clamp(-2.5, 2.5);
        self.buf[self.write_pos & DWG_BUF_MASK] = string_out;
        self.write_pos = (self.write_pos + 1) & DWG_BUF_MASK;

        // 6. 仅在真实明显滑音（>2.5 半音/秒）时注入轻柔摩擦声，杜绝散音/微揉弦沙沙底噪
        let target_slide = if slide_speed > 2.5 {
            ((slide_speed - 2.5) / 10.0).min(1.0)
        } else {
            0.0
        };
        self.slide_env_lp += (target_slide - self.slide_env_lp) * 0.006;
        let friction = if self.slide_env_lp > 0.02 {
            let nz = self.next_noise();
            self.slide_bp.process(nz) * self.slide_env_lp * 0.012 * self.vel
        } else {
            0.0
        };

        // 6.5 指甲触弦微瞬态 + 桐木面板共鸣轻叩
        let mut pluck_trans = 0.0_f32;
        if self.pluck_click_env > 1e-4 {
            let nz = self.next_noise();
            pluck_trans += self.pluck_click_bp.process(nz) * self.pluck_click_env;
            self.pluck_click_env *= self.pluck_click_decay;
        }
        if self.wood_tap_env > 1e-4 {
            let nz = self.next_noise();
            pluck_trans += self.wood_tap_bp.process(nz) * self.wood_tap_env;
            self.wood_tap_env *= self.wood_tap_decay;
        }

        // 7. 平行二阶带通琴体共振滤波器组 + 干净高通去直流/去闷
        let dry = string_out + friction + pluck_trans;
        let mut body = 0.0_f32;
        for i in 0..BODY_MODES {
            body += self.body_bp[i].process(dry) * self.body_gain[i];
        }
        let mixed = dry * (1.0 - self.body_mix) + body * self.body_mix * 0.95;
        let mut out = self.dc_hp.process(mixed) * 1.10 * self.expr_smooth;

        if !self.gate {
            self.rel_env *= self.rel_coeff;
            out *= self.rel_env;
        }
        let rms_cur = out.abs();
        self.out_rms_lp += (rms_cur - self.out_rms_lp) * 0.002;
        if (!self.gate && self.rel_env < 1e-4)
            || (self.exc_pos >= self.exc_len && self.out_rms_lp < 1e-5)
        {
            self.active = false;
        }
        if self.declick_offset.abs() > 1e-6 {
            out += self.declick_offset;
            self.declick_offset *= self.declick_coeff;
        } else {
            self.declick_offset = 0.0;
        }
        // 奇对称柔和防爆饱和（消除重拨多弦叠加硬削波，同时保持零直流偏移）
        let sat = 0.98 * libm::tanhf(out / 0.98);
        self.last_out = sat;
        sat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guqin_dwg_renders_clean_decay_and_slides() {
        let mut v = GuqinDwgVoice::new();
        v.note_on_hz(48_000.0, 146.83, 0.85, false, 80.0, 3.8, 8.0, 280.0);
        let mut peak = 0.0_f32;
        for i in 0..24_000 {
            if i == 12_000 {
                // Smooth fretless slide up a major second
                v.note_on_hz(48_000.0, 164.81, 0.85, true, 90.0, 3.8, 8.0, 280.0);
            }
            let s = v.next_sample();
            assert!(s.is_finite());
            peak = peak.max(s.abs());
        }
        assert!(peak > 0.08, "guqin dwg peak too low: {peak}");
        v.note_off();
        for _ in 0..96_000 {
            let _ = v.next_sample();
            if !v.is_active() {
                break;
            }
        }
        assert!(!v.is_active());
    }

    #[test]
    fn guqin_fortissimo_zero_hard_clip() {
        let mut v = GuqinDwgVoice::new();
        v.note_on_hz(48_000.0, 146.83, 1.0, false, 0.0, 3.8, 8.0, 280.0);
        let mut peak = 0.0_f32;
        let mut flat_top = 0usize;
        for _ in 0..8000 {
            let y = v.next_sample();
            assert!(y.is_finite());
            peak = peak.max(y.abs());
            if y.abs() >= 0.9799 {
                flat_top += 1;
            }
        }
        assert!(peak < 0.98, "Guqin clipped at 0.98 ceiling: peak={peak}");
        assert_eq!(flat_top, 0, "Guqin flat-top clipping samples: {flat_top}");
    }

    #[test]
    fn guqin_active_repluck_zero_step_click() {
        let sr = 48_000.0_f32;
        let mut v = GuqinDwgVoice::new();
        v.note_on_hz(sr, 65.41, 1.0, false, 0.0, 4.5, 10.0, 260.0);
        let mut prev = 0.0_f32;
        let mut boundary_jump = 0.0_f32;
        for i in 0..8000 {
            if i == 3000 {
                // Re-pluck active ringing string at full velocity
                v.note_on_hz(sr, 98.00, 1.0, false, 0.0, 4.5, 10.0, 260.0);
            }
            let y = v.next_sample();
            if i == 3000 {
                boundary_jump = (y - prev).abs();
            }
            prev = y;
        }
        assert!(
            boundary_jump < 0.04,
            "Guqin active re-pluck step click too large: |dx|={boundary_jump:.4}"
        );
    }
}
