//! # 民族弹拨乐器双极化数字波导物理建模声部（古筝 / 中阮 / 三弦）
//!
//! 针对不同弹拨乐器的真实声学物理机制构建专用激励与琴箱共振：
//! 1. **双极化刚性弦波导（Vertical + Horizontal）**：
//!    - 垂直极化与琴码强耦合，负责明亮起振与木腔能量传递；
//!    - 水平极化弱耦合且存在微弱拍频失谐，负责真弦悠长余韵与自然泛音微颤；
//!    - 3 阶 Lagrange 分数延迟线 + 1 阶全通色散滤波器模拟弦刚度（轻微非谐性）；
//!    - 双波导槽乒乓发声：新音起振时旧音自然衰减（或连奏滑音），杜绝截断“啪”声并还原古筝余音交叠。
//! 2. **物理拨弦激励器**：
//!    - 拨弦位置梳状滤波（$1 - z^{-\beta L}$）+ 随力度开合的义甲/拨片接触柔度低通 + 干脆甲片/拨片微瞬态；
//!    - 三弦额外耦合蟒皮鼓面模态冲击（~205 Hz / ~455 Hz 紧绷皮膜弹跳瞬态）。
//! 3. **多模态琴箱共振体与近场木腔**：
//!    - 6 阶双二阶共振峰/模态滤波网络（气腔 Helmholtz + 面板主振 + 木腔中频 + 琴码/皮膜峰 + 明亮泛音 + 空气滚降），
//!      配合微弱近场木腔早反射（立体声自然展宽）。
//! 4. **演奏技法与 MIDI 控制**：
//!    - S 型加减速滑音（`smoothstep`）、前倚音/垫滑音、打音/按音点缀、句尾回滑、逐周期有机揉弦，
//!      以及实时 CC1（揉弦）、CC5（滑音时长）、CC11（表情动态）。
//!
//! 全程零堆分配、纯 `libm`、无 `unsafe`。

/// 2 的幂次波导延迟环长度（48 kHz 下支持低至约 48 Hz，覆盖古筝 D2 / 中阮 G2 / 三弦 A2）。
const PLUCK_BUF_LEN: usize = 1024;
/// 波导环缓冲掩码。
const PLUCK_BUF_MASK: usize = PLUCK_BUF_LEN - 1;
/// 近场木腔早反射环长度（48 kHz 下约 42 ms）。
const PLUCK_AIR_LEN: usize = 2048;
/// 近场木腔早反射掩码。
const PLUCK_AIR_MASK: usize = PLUCK_AIR_LEN - 1;

/// 民族弹拨乐器物理声学配置档案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluckedProfile {
    /// 古筝（钢丝尼龙缠弦 + 义甲近雁柱拨弦 + 桐木长共鸣箱 + 余韵悠长）。
    Guzheng,
    /// 中阮（圆形红木/桐木月琴箱 + 厚拨片近音孔拨弦 + 圆润温暖中频）。
    Zhongruan,
    /// 三弦（蟒皮鼓箱 + 犀角/玳瑁拨片近琴码拨弦 + 紧绷干脆皮膜瞬态与快速衰减）。
    Sanxian,
}

#[derive(Debug, Clone, Copy)]
struct PluckParams {
    /// 拨弦位置比例 beta（距琴码/雁柱占有效弦长比，越小越亮越脆）。
    pick_pos: f32,
    /// 软拨/重拨激励低通截止（Hz）。
    exc_lp_min_hz: f32,
    exc_lp_max_hz: f32,
    /// 激励脉冲时长（ms）。
    exc_ms: f32,
    /// 义甲/拨片接触脆音强度与中心频率（Hz, Q）。
    nail_click_gain: f32,
    nail_click_hz: f32,
    nail_click_q: f32,
    /// 垂直极化与水平极化衰减基线（秒，对应 220 Hz 参考音高）。
    t60_v_ref: f32,
    t60_h_ref: f32,
    /// 高频阻尼系数基线（0..0.45，越大高频衰减越快）。
    damp_v: f32,
    damp_h: f32,
    /// 双极化微失谐（音分，产生自然余韵微颤）。
    pol_detune_cents: f32,
    /// 弦刚度色散全通系数（0..0.28）。
    dispersion: f32,
    /// 水平极化激励与混音权重。
    horiz_exc: f32,
    horiz_mix: f32,
    /// 蟒皮鼓面瞬态冲击增益（仅三弦显著）及双皮膜模态频率（Hz）。
    skin_pop_gain: f32,
    skin_f1_hz: f32,
    skin_f2_hz: f32,
    /// 琴箱高通与高架滚降。
    cavity_hp_hz: f32,
    high_shelf_hz: f32,
    high_shelf_db: f32,
    /// 5 段琴箱主体共振参数 `(freq_hz, q, gain_db)`。
    body_eq: [(f32, f32, f32); 5],
    /// 并联木腔/皮腔带通共振混合量与两路主腔模态 `(freq_hz, q, gain)`。
    chamber_mix: f32,
    chamber_m1: (f32, f32, f32),
    chamber_m2: (f32, f32, f32),
    /// 近场木腔早反射混音。
    air_mix: f32,
    /// 输出基准增益。
    out_gain: f32,
    /// 揉弦上偏比例（古筝按弦只增张力，偏正）。
    vib_up_bias: f32,
    /// 默认自然衰减门限（松键后是否自然延音：古筝近乎不截断，三弦较干脆）。
    release_damp_factor: f32,
}

impl PluckedProfile {
    const fn params(self) -> PluckParams {
        match self {
            PluckedProfile::Guzheng => PluckParams {
                pick_pos: 0.145,
                exc_lp_min_hz: 2200.0,
                exc_lp_max_hz: 6000.0,
                exc_ms: 2.5,
                nail_click_gain: 0.15,
                nail_click_hz: 3500.0,
                nail_click_q: 2.2,
                t60_v_ref: 2.65,
                t60_h_ref: 4.40,
                damp_v: 0.132,
                damp_h: 0.078,
                pol_detune_cents: 1.05,
                dispersion: 0.085,
                horiz_exc: 0.66,
                horiz_mix: 0.55,
                skin_pop_gain: 0.0,
                skin_f1_hz: 200.0,
                skin_f2_hz: 420.0,
                cavity_hp_hz: 65.0,
                high_shelf_hz: 5000.0,
                high_shelf_db: -3.6,
                // 桐木长箱：音孔气腔 + 饱满桐木面板 + 中频木温 + 雁柱桥峰 + 丝尼龙泛音
                body_eq: [
                    (115.0, 2.2, 3.8),
                    (230.0, 1.9, 5.2),
                    (465.0, 1.8, 3.4),
                    (960.0, 2.0, 3.2),
                    (2350.0, 1.9, 1.8),
                ],
                chamber_mix: 0.28,
                chamber_m1: (220.0, 3.2, 0.78),
                chamber_m2: (720.0, 3.5, 0.58),
                air_mix: 0.28,
                out_gain: 0.96,
                vib_up_bias: 0.65,
                release_damp_factor: 0.999_85,
            },
            PluckedProfile::Zhongruan => PluckParams {
                pick_pos: 0.215,
                exc_lp_min_hz: 1750.0,
                exc_lp_max_hz: 5100.0,
                exc_ms: 2.7,
                nail_click_gain: 0.23,
                nail_click_hz: 2500.0,
                nail_click_q: 2.0,
                t60_v_ref: 1.85,
                t60_h_ref: 3.00,
                damp_v: 0.165,
                damp_h: 0.108,
                pol_detune_cents: 0.90,
                dispersion: 0.065,
                horiz_exc: 0.56,
                horiz_mix: 0.45,
                skin_pop_gain: 0.0,
                skin_f1_hz: 180.0,
                skin_f2_hz: 360.0,
                cavity_hp_hz: 76.0,
                high_shelf_hz: 4500.0,
                high_shelf_db: -4.2,
                // 圆形红木/桐木月琴箱：圆润低中频空气腔 + 厚实木腹 + 清润拨片颗粒
                body_eq: [
                    (158.0, 2.2, 4.4),
                    (320.0, 2.0, 5.0),
                    (640.0, 1.9, 3.4),
                    (1280.0, 2.1, 2.2),
                    (2450.0, 1.9, -0.4),
                ],
                chamber_mix: 0.28,
                chamber_m1: (165.0, 3.5, 0.78),
                chamber_m2: (495.0, 3.2, 0.60),
                air_mix: 0.23,
                out_gain: 1.42,
                vib_up_bias: 0.25,
                release_damp_factor: 0.999_60,
            },
            PluckedProfile::Sanxian => PluckParams {
                pick_pos: 0.105,
                exc_lp_min_hz: 2450.0,
                exc_lp_max_hz: 6600.0,
                exc_ms: 1.7,
                nail_click_gain: 0.28,
                nail_click_hz: 3250.0,
                nail_click_q: 2.3,
                t60_v_ref: 0.94,
                t60_h_ref: 1.48,
                damp_v: 0.195,
                damp_h: 0.140,
                pol_detune_cents: 1.45,
                dispersion: 0.125,
                horiz_exc: 0.45,
                horiz_mix: 0.36,
                // 紧绷蟒皮鼓面微弹跳瞬态（克制干脆，不抢弦音）
                skin_pop_gain: 0.13,
                skin_f1_hz: 265.0,
                skin_f2_hz: 590.0,
                cavity_hp_hz: 115.0,
                high_shelf_hz: 5000.0,
                high_shelf_db: -2.8,
                // 蟒皮鼓箱：收紧超低频、突出皮膜绷紧中频与干脆拨片颗粒
                body_eq: [
                    (220.0, 2.4, 3.2),
                    (520.0, 2.5, 5.2),
                    (1040.0, 2.3, 4.4),
                    (2050.0, 2.1, 3.5),
                    (3650.0, 1.9, 1.2),
                ],
                chamber_mix: 0.28,
                chamber_m1: (255.0, 4.0, 0.72),
                chamber_m2: (540.0, 4.2, 0.70),
                air_mix: 0.16,
                out_gain: 0.65,
                vib_up_bias: 0.35,
                release_damp_factor: 0.999_20,
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PluckBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl PluckBiquad {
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

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    fn set_peaking(&mut self, sr: f32, freq: f32, q: f32, gain_db: f32) {
        let fc = freq.clamp(40.0, sr * 0.45);
        let q = q.max(0.35);
        let a = libm::powf(10.0, gain_db / 40.0);
        let w0 = core::f32::consts::TAU * fc / sr;
        let alpha = libm::sinf(w0) / (2.0 * q);
        let cosw = libm::cosf(w0);
        let a0 = 1.0 + alpha / a;
        let inv = 1.0 / a0;
        self.b0 = (1.0 + alpha * a) * inv;
        self.b1 = (-2.0 * cosw) * inv;
        self.b2 = (1.0 - alpha * a) * inv;
        self.a1 = (-2.0 * cosw) * inv;
        self.a2 = (1.0 - alpha / a) * inv;
    }

    fn set_bandpass(&mut self, sr: f32, freq: f32, q: f32) {
        let fc = freq.clamp(40.0, sr * 0.45);
        let q = q.max(0.4);
        let w0 = core::f32::consts::TAU * fc / sr;
        let alpha = libm::sinf(w0) / (2.0 * q);
        let cosw = libm::cosf(w0);
        let a0 = 1.0 + alpha;
        let inv = 1.0 / a0;
        self.b0 = alpha * inv;
        self.b1 = 0.0;
        self.b2 = -alpha * inv;
        self.a1 = (-2.0 * cosw) * inv;
        self.a2 = (1.0 - alpha) * inv;
    }

    fn set_highpass(&mut self, sr: f32, freq: f32, q: f32) {
        let fc = freq.clamp(25.0, sr * 0.42);
        let q = q.max(0.4);
        let w0 = core::f32::consts::TAU * fc / sr;
        let alpha = libm::sinf(w0) / (2.0 * q);
        let cosw = libm::cosf(w0);
        let a0 = 1.0 + alpha;
        let inv = 1.0 / a0;
        self.b0 = ((1.0 + cosw) * 0.5) * inv;
        self.b1 = -(1.0 + cosw) * inv;
        self.b2 = ((1.0 + cosw) * 0.5) * inv;
        self.a1 = (-2.0 * cosw) * inv;
        self.a2 = (1.0 - alpha) * inv;
    }

    fn set_high_shelf(&mut self, sr: f32, freq: f32, gain_db: f32) {
        let fc = freq.clamp(200.0, sr * 0.45);
        let a = libm::powf(10.0, gain_db / 40.0);
        let w0 = core::f32::consts::TAU * fc / sr;
        let cosw = libm::cosf(w0);
        let sinw = libm::sinf(w0);
        let alpha = sinw * 0.5 * libm::sqrtf(2.0);
        let two_sqrt_a_alpha = 2.0 * libm::sqrtf(a) * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * cosw + two_sqrt_a_alpha;
        let inv = 1.0 / a0;
        self.b0 = a * ((a + 1.0) + (a - 1.0) * cosw + two_sqrt_a_alpha) * inv;
        self.b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cosw) * inv;
        self.b2 = a * ((a + 1.0) + (a - 1.0) * cosw - two_sqrt_a_alpha) * inv;
        self.a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cosw) * inv;
        self.a2 = ((a + 1.0) - (a - 1.0) * cosw - two_sqrt_a_alpha) * inv;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        let z1 = self.b1 * x - self.a1 * y + self.z2;
        let z2 = self.b2 * x - self.a2 * y;
        self.z1 = flush_denormal(z1);
        self.z2 = flush_denormal(z2);
        y
    }
}

/// 3 阶 Lagrange 分数延迟线（无品滑音、按音与揉弦平滑跟踪）。
#[derive(Debug, Clone)]
struct FracDelay {
    buf: [f32; PLUCK_BUF_LEN],
    write_pos: usize,
}

impl FracDelay {
    const fn new() -> Self {
        Self {
            buf: [0.0; PLUCK_BUF_LEN],
            write_pos: 0,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.write_pos = 0;
    }

    #[inline]
    fn push(&mut self, x: f32) {
        self.buf[self.write_pos] = flush_denormal(x);
        self.write_pos = (self.write_pos + 1) & PLUCK_BUF_MASK;
    }

    #[inline]
    fn read(&self, delay_samples: f32) -> f32 {
        let d = delay_samples.clamp(2.0, (PLUCK_BUF_LEN - 6) as f32);
        let d_int = d as usize;
        let frac = d - d_int as f32;
        // 居中区间 4 点 3 阶 Lagrange 插值（xm1, x0, x1, x2 对应 d_int-1..d_int+2，全频带严格无源 |H|<=1）
        let xm1 = self.buf[(self.write_pos + PLUCK_BUF_LEN - (d_int - 1)) & PLUCK_BUF_MASK];
        let x0 = self.buf[(self.write_pos + PLUCK_BUF_LEN - d_int) & PLUCK_BUF_MASK];
        let x1 = self.buf[(self.write_pos + PLUCK_BUF_LEN - (d_int + 1)) & PLUCK_BUF_MASK];
        let x2 = self.buf[(self.write_pos + PLUCK_BUF_LEN - (d_int + 2)) & PLUCK_BUF_MASK];

        let c0 = x0;
        let c1 = (-1.0 / 3.0) * xm1 - 0.5 * x0 + x1 - (1.0 / 6.0) * x2;
        let c2 = 0.5 * xm1 - x0 + 0.5 * x1;
        let c3 = (-1.0 / 6.0) * xm1 + 0.5 * x0 - 0.5 * x1 + (1.0 / 6.0) * x2;
        ((c3 * frac + c2) * frac + c1) * frac + c0
    }
}

/// 单根双极化弹拨弦波导槽（支持双槽乒乓自然余音叠加）。
#[derive(Debug, Clone)]
struct PluckedStringSlot {
    sr: f32,
    active: bool,
    gate: bool,
    delay_v: FracDelay,
    delay_h: FracDelay,
    /// 拨弦位置梳状延迟线（仅在激励脉冲期使用）。
    pick_comb: FracDelay,
    /// 环内低通阻尼状态。
    lp_v: f32,
    lp_h: f32,
    /// 弦刚度 1 阶全通色散状态。
    ap_x_v: f32,
    ap_y_v: f32,
    ap_x_h: f32,
    ap_y_h: f32,
    /// 环内直流阻隔状态。
    dc_x_v: f32,
    dc_y_v: f32,
    dc_x_h: f32,
    dc_y_h: f32,
    /// 激励噪声低通状态。
    exc_lp: f32,
    exc_lp2: f32,
    /// 激励计数与总样本数。
    exc_samples_left: usize,
    exc_samples_total: usize,
    exc_amp: f32,
    exc_lp_alpha: f32,
    pick_delay_samples: f32,
    /// 义甲/拨片脆音瞬态包络与带通。
    click_env: f32,
    click_decay: f32,
    click_bp: PluckBiquad,
    /// 三弦蟒皮鼓面双模态衰减正弦冲击。
    skin_amp: f32,
    skin_p1: f32,
    skin_p2: f32,
    skin_env1: f32,
    skin_env2: f32,
    /// 音高与 S 型滑音状态。
    cur_f0: f32,
    target_f0: f32,
    slide_start_f0: f32,
    slide_progress: f32,
    slide_dur_sec: f32,
    /// 揉弦状态（逐周期有机抖动）。
    note_age_sec: f32,
    vib_phase: f32,
    vib_rate_hz: f32,
    vib_depth_cents: f32,
    vib_delay_sec: f32,
    vib_cycle_depth_mul: f32,
    vib_cycle_rate_mul: f32,
    /// 实时技法：打音/按音点缀与句尾回滑。
    tap_active: bool,
    tap_age: f32,
    tap_dur: f32,
    tap_semis: f32,
    turn_active: bool,
    turn_age: f32,
    turn_dur: f32,
    turn_semis: f32,
    /// 当前槽衰减能量估计（用于静音回收）。
    env_rms: f32,
    /// 松键额外阻尼包络。
    rel_gain: f32,
    /// 声部噪声 PRNG。
    rng: u32,
}

impl PluckedStringSlot {
    fn new(seed: u32) -> Self {
        Self {
            sr: 48_000.0,
            active: false,
            gate: false,
            delay_v: FracDelay::new(),
            delay_h: FracDelay::new(),
            pick_comb: FracDelay::new(),
            lp_v: 0.0,
            lp_h: 0.0,
            ap_x_v: 0.0,
            ap_y_v: 0.0,
            ap_x_h: 0.0,
            ap_y_h: 0.0,
            dc_x_v: 0.0,
            dc_y_v: 0.0,
            dc_x_h: 0.0,
            dc_y_h: 0.0,
            exc_lp: 0.0,
            exc_lp2: 0.0,
            exc_samples_left: 0,
            exc_samples_total: 1,
            exc_amp: 0.0,
            exc_lp_alpha: 0.5,
            pick_delay_samples: 8.0,
            click_env: 0.0,
            click_decay: 0.99,
            click_bp: PluckBiquad::identity(),
            skin_amp: 0.0,
            skin_p1: 0.0,
            skin_p2: 0.0,
            skin_env1: 0.0,
            skin_env2: 0.0,
            cur_f0: 220.0,
            target_f0: 220.0,
            slide_start_f0: 220.0,
            slide_progress: 1.0,
            slide_dur_sec: 0.04,
            note_age_sec: 0.0,
            vib_phase: 0.0,
            vib_rate_hz: 5.0,
            vib_depth_cents: 12.0,
            vib_delay_sec: 0.14,
            vib_cycle_depth_mul: 1.0,
            vib_cycle_rate_mul: 1.0,
            tap_active: false,
            tap_age: 0.0,
            tap_dur: 0.05,
            tap_semis: 0.0,
            turn_active: false,
            turn_age: 0.0,
            turn_dur: 0.2,
            turn_semis: 0.0,
            env_rms: 0.0,
            rel_gain: 1.0,
            rng: seed.max(1),
        }
    }

    fn reset(&mut self) {
        self.active = false;
        self.gate = false;
        self.delay_v.reset();
        self.delay_h.reset();
        self.pick_comb.reset();
        self.lp_v = 0.0;
        self.lp_h = 0.0;
        self.ap_x_v = 0.0;
        self.ap_y_v = 0.0;
        self.ap_x_h = 0.0;
        self.ap_y_h = 0.0;
        self.dc_x_v = 0.0;
        self.dc_y_v = 0.0;
        self.dc_x_h = 0.0;
        self.dc_y_h = 0.0;
        self.exc_lp = 0.0;
        self.exc_lp2 = 0.0;
        self.exc_samples_left = 0;
        self.click_env = 0.0;
        self.click_bp.reset();
        self.skin_env1 = 0.0;
        self.skin_env2 = 0.0;
        self.tap_active = false;
        self.turn_active = false;
        self.env_rms = 0.0;
        self.rel_gain = 1.0;
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        ((x as f32) * (1.0 / u32::MAX as f32)) * 2.0 - 1.0
    }

    #[allow(clippy::too_many_arguments)]
    fn trigger(
        &mut self,
        sr: f32,
        p: &PluckParams,
        f0_hz: f32,
        vel_norm: f32,
        legato: bool,
        porta_ms: f32,
        vib_rate_hz: f32,
        vib_depth_cents: f32,
        vib_delay_ms: f32,
        grace: Option<(f32, f32)>,
        porta_scale: f32,
    ) {
        self.sr = sr.max(8000.0);
        let f0 = f0_hz.clamp(48.0, self.sr * 0.20);
        self.target_f0 = f0;
        self.vib_rate_hz = vib_rate_hz.clamp(2.5, 8.5);
        self.vib_depth_cents = vib_depth_cents.clamp(0.0, 48.0);
        self.vib_delay_sec = (vib_delay_ms * 0.001).clamp(0.04, 0.6);
        self.tap_active = false;
        self.turn_active = false;

        if legato && self.active {
            // 连奏走手/按音滑音：保留弦内能量，平滑 S 曲线变调
            self.slide_start_f0 = self.cur_f0;
            self.slide_progress = 0.0;
            self.slide_dur_sec = (porta_ms * 0.001 * porta_scale).clamp(0.018, 0.35);
            self.gate = true;
            self.rel_gain = 1.0;
            self.note_age_sec = 0.0;
            return;
        }

        // 新音起振：清空当前槽状态准备纯净拨弦激励
        self.reset();
        self.active = true;
        self.gate = true;
        self.rel_gain = 1.0;
        self.note_age_sec = 0.0;
        self.vib_phase = 0.0;
        self.vib_cycle_depth_mul = 0.92 + 0.16 * (self.next_noise() * 0.5 + 0.5);
        self.vib_cycle_rate_mul = 0.93 + 0.14 * (self.next_noise() * 0.5 + 0.5);

        if let Some((grace_semis, grace_ms)) = grace {
            let start_f0 = (f0 * libm::powf(2.0, grace_semis / 12.0)).clamp(48.0, self.sr * 0.20);
            self.cur_f0 = start_f0;
            self.slide_start_f0 = start_f0;
            self.slide_progress = 0.0;
            self.slide_dur_sec = (grace_ms * 0.001 * porta_scale).clamp(0.028, 0.28);
        } else {
            self.cur_f0 = f0;
            self.slide_start_f0 = f0;
            self.slide_progress = 1.0;
            self.slide_dur_sec = 0.02;
        }

        // 拨弦脉冲长度：至少覆盖半周期与物理义甲接触时间
        let period_samples = self.sr / self.cur_f0;
        let exc_len =
            ((p.exc_ms * 0.001 * self.sr).max(period_samples * 0.55) as usize).clamp(32, 320);
        self.exc_samples_total = exc_len;
        self.exc_samples_left = exc_len;
        self.exc_amp = 0.58 * (0.30 + 0.70 * libm::powf(vel_norm, 0.85));

        // 拨弦位置梳状延迟（防止与整周期冲突）
        self.pick_delay_samples =
            (period_samples * p.pick_pos).clamp(2.5, (PLUCK_BUF_LEN - 16) as f32);

        // 义甲/拨片接触柔度低通：力度越强高频越亮
        let bright_fc = p.exc_lp_min_hz + (p.exc_lp_max_hz - p.exc_lp_min_hz) * vel_norm;
        let w = core::f32::consts::TAU * bright_fc.clamp(300.0, self.sr * 0.44) / self.sr;
        self.exc_lp_alpha = (w / (1.0 + w)).clamp(0.04, 0.92);

        // 义甲/拨片微瞬态脆音（干脆、极短 1.8~3.2 ms）
        self.click_bp
            .set_bandpass(self.sr, p.nail_click_hz, p.nail_click_q);
        self.click_env = p.nail_click_gain * (0.25 + 0.75 * vel_norm * vel_norm);
        self.click_decay = libm::expf(-1.0 / (0.0022 * self.sr));

        // 蟒皮鼓面弹跳瞬态（三弦特有）
        self.skin_amp = p.skin_pop_gain * (0.30 + 0.70 * vel_norm);
        self.skin_p1 = 0.0;
        self.skin_p2 = 0.0;
        self.skin_env1 = if self.skin_amp > 0.001 { 1.0 } else { 0.0 };
        self.skin_env2 = if self.skin_amp > 0.001 { 0.75 } else { 0.0 };
        self.env_rms = 0.25;
    }

    fn release(&mut self) {
        self.gate = false;
    }

    #[inline]
    fn process_sample(&mut self, p: &PluckParams, vib_scale: f32, expr_scale: f32) -> f32 {
        if !self.active {
            return 0.0;
        }
        let dt = 1.0 / self.sr;
        self.note_age_sec += dt;

        // 1. S 型对数滑音推进
        let sliding = self.slide_progress < 1.0;
        if sliding {
            self.slide_progress =
                (self.slide_progress + dt / self.slide_dur_sec.max(0.01)).min(1.0);
            let t = self.slide_progress;
            let s = t * t * (3.0 - 2.0 * t);
            let log_ratio = libm::logf((self.target_f0 / self.slide_start_f0.max(20.0)).max(0.05));
            self.cur_f0 = self.slide_start_f0 * libm::expf(log_ratio * s);
        } else {
            self.cur_f0 = self.target_f0;
        }

        // 2. 逐周期有机揉弦（滑音中暂缓，落音后绽放）
        let mut pitch_cents = 0.0_f32;
        if !sliding && self.vib_depth_cents > 0.01 && vib_scale > 0.001 {
            let vib_env = ((self.note_age_sec - self.vib_delay_sec) / 0.14).clamp(0.0, 1.0);
            let prev_phase = self.vib_phase;
            self.vib_phase += dt * self.vib_rate_hz * self.vib_cycle_rate_mul;
            if self.vib_phase >= 1.0 {
                self.vib_phase -= 1.0;
                if prev_phase < 1.0 {
                    let r1 = self.next_noise() * 0.5 + 0.5;
                    let r2 = self.next_noise() * 0.5 + 0.5;
                    self.vib_cycle_depth_mul = 0.80 + 0.36 * r1;
                    self.vib_cycle_rate_mul = 0.88 + 0.24 * r2;
                }
            }
            let raw_sin = libm::sinf(core::f32::consts::TAU * self.vib_phase);
            // 按弦揉弦略偏上（古筝尤其明显）
            let shaped = raw_sin + p.vib_up_bias * (0.5 + 0.5 * raw_sin) * 0.45;
            pitch_cents +=
                shaped * self.vib_depth_cents * vib_env * vib_scale * self.vib_cycle_depth_mul;
        }

        // 3. 打音 / 按音点缀
        if self.tap_active {
            self.tap_age += dt;
            if self.tap_age >= self.tap_dur {
                self.tap_active = false;
            } else {
                let u = self.tap_age / self.tap_dur;
                let bump = libm::sinf(core::f32::consts::PI * u);
                pitch_cents += self.tap_semis * 100.0 * bump * bump;
            }
        }

        // 4. 句尾回滑
        if self.turn_active {
            self.turn_age += dt;
            if self.turn_age >= self.turn_dur {
                self.turn_active = false;
            } else {
                let u = self.turn_age / self.turn_dur;
                let s = u * u * (3.0 - 2.0 * u);
                pitch_cents += self.turn_semis * 100.0 * s;
            }
        }

        let eff_f0 =
            (self.cur_f0 * libm::powf(2.0, pitch_cents / 1200.0)).clamp(48.0, self.sr * 0.20);

        // 5. 物理拨弦激励脉冲（拨弦位置梳状 + 义甲柔度双级低通）
        let mut exc_v = 0.0_f32;
        let mut exc_h = 0.0_f32;
        if self.exc_samples_left > 0 {
            let idx = self.exc_samples_total - self.exc_samples_left;
            let u = idx as f32 / self.exc_samples_total.max(1) as f32;
            // 升余弦钟形窗口：柔和但饱满的起振包络，彻底避免阶跃“啪”声
            let win = 0.5 - 0.5 * libm::cosf(core::f32::consts::TAU * u);
            let n = self.next_noise();
            self.exc_lp += self.exc_lp_alpha * (n - self.exc_lp);
            self.exc_lp2 += self.exc_lp_alpha * (self.exc_lp - self.exc_lp2);
            let shaped = self.exc_lp2 * win * self.exc_amp;
            self.pick_comb.push(shaped);
            let combed = shaped - 0.88 * self.pick_comb.read(self.pick_delay_samples);
            exc_v = combed;
            exc_h = combed * p.horiz_exc;
            self.exc_samples_left -= 1;
        }

        // 6. 双极化数字波导循环（含 1 阶刚度色散 + 频率相关阻尼 + 轻微琴码交叉耦合）
        let period_v = self.sr / eff_f0;
        let period_h = period_v * libm::powf(2.0, -p.pol_detune_cents / 1200.0);

        // 补偿环内低通与全通引入的约 0.55~0.85 样本相位群延迟，确保音准精确
        let disp_a = p.dispersion.clamp(0.0, 0.28);
        let pitch_ratio = (eff_f0 / 220.0).clamp(0.35, 4.5);
        let damp_v = (p.damp_v * libm::powf(pitch_ratio, 0.32)).clamp(0.04, 0.48);
        let damp_h = (p.damp_h * libm::powf(pitch_ratio, 0.28)).clamp(0.03, 0.42);
        let group_comp_v =
            0.5 * damp_v / (1.0 - damp_v).max(0.2) + (1.0 - disp_a) / (1.0 + disp_a) * 0.15;
        let group_comp_h =
            0.5 * damp_h / (1.0 - damp_h).max(0.2) + (1.0 - disp_a) / (1.0 + disp_a) * 0.15;

        let raw_v = self.delay_v.read((period_v - group_comp_v).max(2.5));
        let raw_h = self.delay_h.read((period_h - group_comp_h).max(2.5));

        // 每周期反射衰减系数（高音自然衰减更快，低音余韵更长）
        let t60_v = (p.t60_v_ref / libm::powf(pitch_ratio, 0.58)).clamp(0.28, 6.5);
        let t60_h = (p.t60_h_ref / libm::powf(pitch_ratio, 0.52)).clamp(0.45, 9.0);
        let g_v = libm::expf(-6.907_755 / (t60_v * eff_f0)).clamp(0.92, 0.9994);
        let g_h = libm::expf(-6.907_755 / (t60_h * eff_f0)).clamp(0.94, 0.9997);

        // 1 阶环内低通阻尼
        self.lp_v = (1.0 - damp_v) * raw_v + damp_v * self.lp_v;
        self.lp_h = (1.0 - damp_h) * raw_h + damp_h * self.lp_h;

        // 1 阶刚度色散全通：y[n] = -a * x[n] + x[n-1] + a * y[n-1]
        let ap_out_v = -disp_a * self.lp_v + self.ap_x_v + disp_a * self.ap_y_v;
        self.ap_x_v = self.lp_v;
        self.ap_y_v = flush_denormal(ap_out_v);

        let ap_out_h = -disp_a * self.lp_h + self.ap_x_h + disp_a * self.ap_y_h;
        self.ap_x_h = self.lp_h;
        self.ap_y_h = flush_denormal(ap_out_h);

        // 环内归一化直流阻隔（全频带增益严格 <= 1.0，防止高频正反馈自激）
        let dc_out_v = 0.998_75 * (ap_out_v - self.dc_x_v) + 0.9975 * self.dc_y_v;
        self.dc_x_v = ap_out_v;
        self.dc_y_v = flush_denormal(dc_out_v);

        let dc_out_h = 0.998_75 * (ap_out_h - self.dc_x_h) + 0.9975 * self.dc_y_h;
        self.dc_x_h = ap_out_h;
        self.dc_y_h = flush_denormal(dc_out_h);

        // 琴码能量守恒正交微耦合（旋转角 ~0.0035 rad）使两极化能量自然交换而不增益
        let v_d = dc_out_v * g_v;
        let h_d = dc_out_h * g_h;
        let fb_v = (0.999_994 * v_d + 0.0035 * h_d) + exc_v;
        let fb_h = (0.999_994 * h_d - 0.0035 * v_d) + exc_h;
        self.delay_v.push(fb_v.clamp(-2.5, 2.5));
        self.delay_h.push(fb_h.clamp(-2.5, 2.5));

        // 7. 义甲/拨片微瞬态 + 三弦蟒皮鼓面瞬态
        let mut transient = 0.0_f32;
        if self.click_env > 1e-4 {
            let noise = self.next_noise();
            let cn = self.click_bp.process(noise);
            transient += cn * self.click_env;
            self.click_env *= self.click_decay;
        }
        if self.skin_env1 > 1e-4 {
            self.skin_p1 += core::f32::consts::TAU * p.skin_f1_hz * dt;
            self.skin_p2 += core::f32::consts::TAU * p.skin_f2_hz * dt;
            let pop = libm::sinf(self.skin_p1) * self.skin_env1
                + 0.58 * libm::sinf(self.skin_p2) * self.skin_env2;
            transient += pop * self.skin_amp;
            self.skin_env1 *= libm::expf(-dt / 0.0095);
            self.skin_env2 *= libm::expf(-dt / 0.0055);
        }

        // 8. 松键后自然阻尼（古筝保留极长余韵，三弦较快收尾）
        if !self.gate {
            self.rel_gain *= p.release_damp_factor;
        }

        let bridge = (dc_out_v + p.horiz_mix * dc_out_h + transient) * self.rel_gain * expr_scale;
        self.env_rms = 0.996 * self.env_rms + 0.004 * bridge.abs();
        if self.exc_samples_left == 0 && self.env_rms < 1.2e-4 && self.note_age_sec > 0.15 {
            self.active = false;
        }
        bridge
    }
}

/// 民族弹拨乐器物理建模声部（古筝 / 中阮 / 三弦），零堆分配、真立体声输出。
#[derive(Debug, Clone)]
pub struct PluckedDwgVoice {
    sr: f32,
    profile: PluckedProfile,
    slots: [PluckedStringSlot; 2],
    active_slot: usize,
    /// 待触发前倚音/滑音 `(semitones, dur_ms)`。
    pending_grace: Option<(f32, f32)>,
    /// MIDI CC 平滑控制状态。
    vib_scale: f32,
    vib_scale_target: f32,
    porta_scale: f32,
    expr_scale: f32,
    expr_scale_target: f32,
    /// 共享琴箱共振滤波器组。
    cavity_hp: PluckBiquad,
    body_eq: [PluckBiquad; 5],
    high_shelf: PluckBiquad,
    chamber_bp1: PluckBiquad,
    chamber_bp2: PluckBiquad,
    /// 近场木腔立体声早反射环。
    air_ring: [f32; PLUCK_AIR_LEN],
    air_pos: usize,
    air_taps: [usize; 4],
    air_lp: f32,
}

impl PluckedDwgVoice {
    /// 创建默认古筝配置的弹拨物理建模声部。
    pub fn new() -> Self {
        let mut v = Self {
            sr: 48_000.0,
            profile: PluckedProfile::Guzheng,
            slots: [
                PluckedStringSlot::new(0x5A17_9C3D),
                PluckedStringSlot::new(0x9E37_79B1),
            ],
            active_slot: 0,
            pending_grace: None,
            vib_scale: 1.0,
            vib_scale_target: 1.0,
            porta_scale: 1.0,
            expr_scale: 1.0,
            expr_scale_target: 1.0,
            cavity_hp: PluckBiquad::identity(),
            body_eq: [PluckBiquad::identity(); 5],
            high_shelf: PluckBiquad::identity(),
            chamber_bp1: PluckBiquad::identity(),
            chamber_bp2: PluckBiquad::identity(),
            air_ring: [0.0; PLUCK_AIR_LEN],
            air_pos: 0,
            air_taps: [271, 613, 1187, 1789],
            air_lp: 0.0,
        };
        v.configure_body(48_000.0, PluckedProfile::Guzheng);
        v
    }

    /// 重置声部状态。
    pub fn reset(&mut self) {
        self.slots[0].reset();
        self.slots[1].reset();
        self.pending_grace = None;
        self.cavity_hp.reset();
        for eq in &mut self.body_eq {
            eq.reset();
        }
        self.high_shelf.reset();
        self.chamber_bp1.reset();
        self.chamber_bp2.reset();
        self.air_ring.fill(0.0);
        self.air_pos = 0;
        self.air_lp = 0.0;
    }

    fn configure_body(&mut self, sr: f32, profile: PluckedProfile) {
        let sr = sr.max(8000.0);
        if (self.sr - sr).abs() < 1.0 && self.profile == profile {
            return;
        }
        self.sr = sr;
        self.profile = profile;
        let p = profile.params();
        self.cavity_hp.set_highpass(sr, p.cavity_hp_hz, 0.75);
        for (i, &(f, q, g)) in p.body_eq.iter().enumerate() {
            self.body_eq[i].set_peaking(sr, f, q, g);
        }
        self.high_shelf
            .set_high_shelf(sr, p.high_shelf_hz, p.high_shelf_db);
        self.chamber_bp1
            .set_bandpass(sr, p.chamber_m1.0, p.chamber_m1.1);
        self.chamber_bp2
            .set_bandpass(sr, p.chamber_m2.0, p.chamber_m2.1);

        let scale = sr / 48_000.0;
        self.air_taps = [
            ((271.0 * scale) as usize).clamp(24, PLUCK_AIR_LEN - 4),
            ((613.0 * scale) as usize).clamp(48, PLUCK_AIR_LEN - 4),
            ((1187.0 * scale) as usize).clamp(96, PLUCK_AIR_LEN - 4),
            ((1789.0 * scale) as usize).clamp(144, PLUCK_AIR_LEN - 4),
        ];
    }

    /// 触发弹拨音符（按基频 Hz）。
    #[allow(clippy::too_many_arguments)]
    pub fn note_on_hz(
        &mut self,
        sr: f32,
        profile: PluckedProfile,
        f0_hz: f32,
        vel_norm: f32,
        legato: bool,
        porta_ms: f32,
        vib_rate_hz: f32,
        vib_depth_cents: f32,
        vib_delay_ms: f32,
    ) {
        self.configure_body(sr, profile);
        let p = profile.params();
        let grace = self.pending_grace.take();

        if legato && self.slots[self.active_slot].active {
            self.slots[self.active_slot].trigger(
                sr,
                &p,
                f0_hz,
                vel_norm,
                true,
                porta_ms,
                vib_rate_hz,
                vib_depth_cents,
                vib_delay_ms,
                grace,
                self.porta_scale,
            );
        } else {
            // 非连奏：乒乓切换到另一波导槽，旧音自然收尾余韵叠加
            self.slots[self.active_slot].release();
            self.active_slot = 1 - self.active_slot;
            self.slots[self.active_slot].trigger(
                sr,
                &p,
                f0_hz,
                vel_norm,
                false,
                porta_ms,
                vib_rate_hz,
                vib_depth_cents,
                vib_delay_ms,
                grace,
                self.porta_scale,
            );
        }
    }

    /// 释放当前音符（保持弦自然余韵衰减）。
    pub fn note_off(&mut self) {
        self.slots[self.active_slot].release();
    }

    /// 是否仍有可听能量。
    pub fn is_active(&self) -> bool {
        self.slots[0].active || self.slots[1].active
    }

    /// 预置下一音符的前倚音/滑音。
    pub fn set_next_grace_slide(&mut self, grace_semis: f32, grace_ms: f32) {
        self.pending_grace = Some((grace_semis.clamp(-12.0, 12.0), grace_ms.clamp(25.0, 280.0)));
    }

    /// 清除已预置的前倚音。
    pub fn clear_pending_ornament(&mut self) {
        self.pending_grace = None;
    }

    /// 在当前持音上触发一次打音/按音点缀。
    pub fn trigger_finger_tap(&mut self, semis: f32, dur_ms: f32) {
        let s = &mut self.slots[self.active_slot];
        if s.active {
            s.tap_active = true;
            s.tap_age = 0.0;
            s.tap_dur = (dur_ms * 0.001).clamp(0.025, 0.16);
            s.tap_semis = semis.clamp(-5.0, 5.0);
        }
    }

    /// 在当前持音上触发一次句尾回滑音。
    pub fn trigger_tail_turn(&mut self, dip_semis: f32, dur_ms: f32) {
        let s = &mut self.slots[self.active_slot];
        if s.active {
            s.turn_active = true;
            s.turn_age = 0.0;
            s.turn_dur = (dur_ms * 0.001).clamp(0.06, 0.45);
            s.turn_semis = dip_semis.clamp(-5.0, 5.0);
        }
    }

    /// 实时表情缩放（MIDI CC11）。
    pub fn set_expression(&mut self, scale: f32) {
        self.expr_scale_target = scale.clamp(0.18, 1.35);
    }

    /// 实时揉弦深度缩放（MIDI CC1）。
    pub fn set_vibrato_scale(&mut self, scale: f32) {
        self.vib_scale_target = scale.clamp(0.0, 2.0);
    }

    /// 实时滑音时长缩放（MIDI CC5）。
    pub fn set_portamento_scale(&mut self, scale: f32) {
        self.porta_scale = scale.clamp(0.40, 2.40);
    }

    /// 渲染单采样真立体声输出 `(left, right)`。
    #[inline]
    pub fn process_stereo(&mut self) -> (f32, f32) {
        self.vib_scale += 0.0025 * (self.vib_scale_target - self.vib_scale);
        self.expr_scale += 0.0025 * (self.expr_scale_target - self.expr_scale);

        let p = self.profile.params();
        let s0 = self.slots[0].process_sample(&p, self.vib_scale, self.expr_scale);
        let s1 = self.slots[1].process_sample(&p, self.vib_scale, self.expr_scale);
        let sum = s0 + s1;

        // 串联琴箱共振塑形
        let mut body = self.cavity_hp.process(sum);
        for eq in &mut self.body_eq {
            body = eq.process(body);
        }
        body = self.high_shelf.process(body);

        // 并联主木腔/蟒皮腔共振叠加（增强实体木箱/鼓箱听感）
        let ch1 = self.chamber_bp1.process(sum) * p.chamber_m1.2;
        let ch2 = self.chamber_bp2.process(sum) * p.chamber_m2.2;
        let mono = (body * (1.0 - 0.35 * p.chamber_mix) + (ch1 + ch2) * p.chamber_mix) * p.out_gain;

        // 温和木腔近场早反射（立体声自然展宽）
        self.air_ring[self.air_pos] = flush_denormal(mono);
        let t0 = self.air_ring[(self.air_pos + PLUCK_AIR_LEN - self.air_taps[0]) & PLUCK_AIR_MASK];
        let t1 = self.air_ring[(self.air_pos + PLUCK_AIR_LEN - self.air_taps[1]) & PLUCK_AIR_MASK];
        let t2 = self.air_ring[(self.air_pos + PLUCK_AIR_LEN - self.air_taps[2]) & PLUCK_AIR_MASK];
        let t3 = self.air_ring[(self.air_pos + PLUCK_AIR_LEN - self.air_taps[3]) & PLUCK_AIR_MASK];
        self.air_pos = (self.air_pos + 1) & PLUCK_AIR_MASK;

        let air_raw = 0.35 * t0 + 0.28 * t1 + 0.22 * t2 + 0.15 * t3;
        self.air_lp = 0.62 * self.air_lp + 0.38 * air_raw;

        let l = mono + p.air_mix * (0.62 * t0 - 0.40 * t1 + 0.34 * t2 + 0.24 * self.air_lp);
        let r = mono + p.air_mix * (-0.54 * t0 + 0.48 * t1 - 0.30 * t3 + 0.24 * self.air_lp);

        // 极轻软限幅防过载
        (soft_limit(l), soft_limit(r))
    }
}

impl Default for PluckedDwgVoice {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn flush_denormal(x: f32) -> f32 {
    if x.abs() < 1e-24 { 0.0 } else { x }
}

#[inline]
fn soft_limit(x: f32) -> f32 {
    if x.abs() <= 0.85 {
        x
    } else {
        0.85_f32.copysign(x) + 0.15 * libm::tanhf((x - 0.85_f32.copysign(x)) / 0.15)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plucked_dwg_all_profiles_render_finite_clean_audio() {
        for (profile, f0) in [
            (PluckedProfile::Guzheng, 293.66_f32),
            (PluckedProfile::Zhongruan, 196.0_f32),
            (PluckedProfile::Sanxian, 220.0_f32),
        ] {
            let mut v = PluckedDwgVoice::new();
            v.note_on_hz(48_000.0, profile, f0, 0.85, false, 36.0, 5.0, 14.0, 120.0);
            let mut energy = 0.0_f32;
            let mut peak = 0.0_f32;
            for i in 0..24_000 {
                if i == 8_000 {
                    v.trigger_finger_tap(2.0, 48.0);
                }
                if i == 16_000 {
                    v.trigger_tail_turn(-1.5, 160.0);
                }
                let (l, r) = v.process_stereo();
                assert!(l.is_finite() && r.is_finite());
                energy += l * l + r * r;
                peak = peak.max(l.abs()).max(r.abs());
            }
            assert!(
                energy > 5.0,
                "{profile:?} produced too little energy: {energy}"
            );
            assert!(peak <= 1.05, "{profile:?} peak clipped: {peak}");
        }
    }
}
