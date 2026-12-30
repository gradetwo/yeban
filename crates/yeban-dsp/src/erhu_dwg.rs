//! # 二胡弓弦粘滑数字波导 + 实测最小相位蟒皮琴筒脉冲响应（IR）声部
//!
//! 融合四层真实声学建模：
//! 1. **无指板指肉阻尼物理波导**：双段 3 阶 Lagrange 分数延迟线 + 稳态 Helmholtz 粘滑弓表；
//!    模拟真实二胡无指板、左手指肉凌空按弦的物理特性——低把位保留丰富歌唱泛音，高把位随有效弦长缩短
//!    自然增强指肉高频吸收，呈现真二胡高音区清透、圆润、如人声轻吟般的悠扬甜润；
//! 2. **琴码-蟒皮加速度辐射微分**：将弦速信号经物理微分倾角转为蟒皮辐射声压；
//! 3. **实测 64 阶最小相位琴筒 IR + 真实蟒皮共振峰与空腔谷**：`480 Hz` 低频收紧、`640 Hz (+7.5 dB)` 温润蟒皮主唱区、
//!    `1150 Hz (-8.5 dB)` 实测琴腔去鼻音深谷、`1660 Hz (+3.6 dB)` 细腻歌唱喉音，配合随弓压开合的动态明暗滤波
//!    与共享木腔空灵余韵（`RT60 ≈ 0.34 s`）；
//! 4. **依音势而变的有机运弓（非机械过山车）与双槽无缝换弓**：根据每个音的力度、音区、上下行音程与连奏关系
//!    自动匹配运弓形态——上行强音果断推起并饱满延续，下行弱音温润叹息渐收，连奏经过音气断意连、顺势流淌；
//!    双物理波导槽乒乓换弓彻底消除换弓“啪”声。
//!
//! 全程零堆分配、纯 `libm`、无 `unsafe`。

/// 2 的幂次波导延迟环长度（48 kHz 下足够容纳低至约 90 Hz 的双段弦长）。
const ERHU_BUF_LEN: usize = 1024;
/// 环缓冲索引掩码。
const ERHU_BUF_MASK: usize = ERHU_BUF_LEN - 1;
/// 实测最小相位琴筒脉冲响应阶数（48 kHz 下约 1.33 ms 琴筒近场共振）。
const ERHU_IR_LEN: usize = 64;
/// 脉冲响应环缓冲掩码。
const ERHU_IR_MASK: usize = ERHU_IR_LEN - 1;
/// 共享木筒与近场空间余韵延迟环长度（48 kHz 下支持至 ~42 ms 早期反射与空灵余韵）。
const ERHU_AIR_LEN: usize = 2048;
/// 共享木筒余韵环缓冲掩码。
const ERHU_AIR_MASK: usize = ERHU_AIR_LEN - 1;

/// 基于 28 段真实专业二胡干声统计包络经实倒谱转换的 64 阶最小相位琴筒脉冲响应（48 kHz）。
const ERHU_BODY_IR: [f32; ERHU_IR_LEN] = [
    0.225_958, 0.162_504, 0.192_143, 0.205_073, 0.201_191, 0.184_685, 0.162_044, 0.139_295,
    0.119_646, 0.102_479, 0.084_087, 0.059_761, 0.026_286, -0.016_272, -0.064_234, -0.111_548,
    -0.152_008, -0.181_449, -0.198_974, -0.206_711, -0.208_306, -0.206_888, -0.203_469, -0.196_501,
    -0.182_789, -0.159_288, -0.124_968, -0.081_881, -0.034_949, 0.009_429, 0.045_369, 0.069_228,
    0.080_397, 0.080_910, 0.074_124, 0.063_124, 0.049_562, 0.033_369, 0.013_394, -0.011_438,
    -0.041_030, -0.073_591, -0.105_924, -0.134_338, -0.155_772, -0.168_620, -0.172_931, -0.169_971,
    -0.161_387, -0.148_396, -0.131_365, -0.109_916, -0.083_468, -0.051_040, -0.015_078, 0.018_687,
    0.044_703, 0.059_326, 0.061_830, 0.054_306, 0.040_640, 0.025_202, 0.011_777, 0.002_971,
];

/// 轻量化双二阶滤波器（Direct Form II Transposed，最小相位）。
#[derive(Debug, Clone, Copy)]
struct ErhuBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl ErhuBiquad {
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

    fn set_lowpass(&mut self, sr: f32, freq: f32, q: f32) {
        let fc = freq.clamp(120.0, sr * 0.45);
        let q = q.max(0.4);
        let w0 = core::f32::consts::TAU * fc / sr;
        let alpha = libm::sinf(w0) / (2.0 * q);
        let cosw = libm::cosf(w0);
        let a0 = 1.0 + alpha;
        let inv = 1.0 / a0;
        self.b0 = ((1.0 - cosw) * 0.5) * inv;
        self.b1 = (1.0 - cosw) * inv;
        self.b2 = ((1.0 - cosw) * 0.5) * inv;
        self.a1 = (-2.0 * cosw) * inv;
        self.a2 = (1.0 - alpha) * inv;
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

/// 3 阶 Lagrange 分数延迟线（无品滑音与压揉音高平滑跟踪）。
#[derive(Debug, Clone)]
struct FracDelay {
    buf: [f32; ERHU_BUF_LEN],
    write_pos: usize,
}

impl FracDelay {
    const fn new() -> Self {
        Self {
            buf: [0.0; ERHU_BUF_LEN],
            write_pos: 0,
        }
    }

    fn reset(&mut self) {
        self.buf = [0.0; ERHU_BUF_LEN];
        self.write_pos = 0;
    }

    #[inline]
    fn push(&mut self, x: f32) {
        self.buf[self.write_pos] = flush_denormal(x);
        self.write_pos = (self.write_pos + 1) & ERHU_BUF_MASK;
    }

    #[inline]
    fn read_lagrange3(&self, delay_samples: f32) -> f32 {
        let d = delay_samples.clamp(2.0, (ERHU_BUF_LEN - 6) as f32);
        let d_int = d as usize;
        let f = d - d_int as f32;
        let base = (self.write_pos + ERHU_BUF_LEN - 1 - d_int) & ERHU_BUF_MASK;
        let y0 = self.buf[(base + 1) & ERHU_BUF_MASK];
        let y1 = self.buf[base];
        let y2 = self.buf[(base + ERHU_BUF_LEN - 1) & ERHU_BUF_MASK];
        let y3 = self.buf[(base + ERHU_BUF_LEN - 2) & ERHU_BUF_MASK];

        let t = f;
        let c0 = -t * (t - 1.0) * (t - 2.0) * (1.0 / 6.0);
        let c1 = (t + 1.0) * (t - 1.0) * (t - 2.0) * 0.5;
        let c2 = -(t + 1.0) * t * (t - 2.0) * 0.5;
        let c3 = (t + 1.0) * t * (t - 1.0) * (1.0 / 6.0);
        c0 * y0 + c1 * y1 + c2 * y2 + c3 * y3
    }
}

/// 共享木筒与近场空灵余韵（双反馈低通延迟网络，让乐句在空气中自然漂浮、余音袅袅）。
#[derive(Debug, Clone)]
struct ErhuAirResonator {
    buf_a: [f32; ERHU_AIR_LEN],
    buf_b: [f32; ERHU_AIR_LEN],
    pos_a: usize,
    pos_b: usize,
    lp_a: f32,
    lp_b: f32,
    delay_a: usize,
    delay_b: usize,
    energy: f32,
}

impl ErhuAirResonator {
    const fn new() -> Self {
        Self {
            buf_a: [0.0; ERHU_AIR_LEN],
            buf_b: [0.0; ERHU_AIR_LEN],
            pos_a: 0,
            pos_b: 0,
            lp_a: 0.0,
            lp_b: 0.0,
            delay_a: 829,  // ~17.3 ms @ 48 kHz
            delay_b: 1399, // ~29.1 ms @ 48 kHz
            energy: 0.0,
        }
    }

    fn configure(&mut self, sr: f32) {
        let da = ((0.0173 * sr) as usize).clamp(64, ERHU_AIR_LEN - 4);
        let db = ((0.0291 * sr) as usize).clamp(128, ERHU_AIR_LEN - 4);
        self.delay_a = da;
        self.delay_b = db;
    }

    fn reset(&mut self) {
        self.buf_a = [0.0; ERHU_AIR_LEN];
        self.buf_b = [0.0; ERHU_AIR_LEN];
        self.pos_a = 0;
        self.pos_b = 0;
        self.lp_a = 0.0;
        self.lp_b = 0.0;
        self.energy = 0.0;
    }

    #[inline]
    fn process(&mut self, dry: f32) -> f32 {
        let ra = (self.pos_a + ERHU_AIR_LEN - self.delay_a) & ERHU_AIR_MASK;
        let rb = (self.pos_b + ERHU_AIR_LEN - self.delay_b) & ERHU_AIR_MASK;
        let tap_a = self.buf_a[ra];
        let tap_b = self.buf_b[rb];

        // 柔和丝滑低通阻尼（保留 500–2200 Hz 温润木腔与清甜余韵，高频自然化开）
        self.lp_a = flush_denormal(self.lp_a + (tap_a - self.lp_a) * 0.22);
        self.lp_b = flush_denormal(self.lp_b + (tap_b - self.lp_b) * 0.17);

        // Hadamard 交叉反馈（RT60 ≈ 0.34 s，温润空灵、余音袅袅而不浑浊）
        let fb = 0.56_f32;
        let in_a = dry + fb * (0.707 * (self.lp_a + self.lp_b));
        let in_b = dry + fb * (0.707 * (self.lp_a - self.lp_b));

        self.buf_a[self.pos_a] = flush_denormal(in_a);
        self.buf_b[self.pos_b] = flush_denormal(in_b);
        self.pos_a = (self.pos_a + 1) & ERHU_AIR_MASK;
        self.pos_b = (self.pos_b + 1) & ERHU_AIR_MASK;

        let wet = 0.52 * self.lp_a + 0.48 * self.lp_b;
        self.energy = flush_denormal(self.energy * 0.9990 + wet.abs() * 0.0010);
        dry + 0.24 * wet
    }
}

#[inline]
fn flush_denormal(x: f32) -> f32 {
    if x.is_finite() && x.abs() >= 1e-20 {
        x
    } else {
        0.0
    }
}

#[inline]
fn soft_clip(x: f32) -> f32 {
    let x = x.clamp(-4.0, 4.0);
    libm::tanhf(x)
}

/// 单槽二胡物理波导与琴筒共鸣核心（由 `ErhuDwgVoice` 双槽乒乓调度以实现零“啪”声换弓）。
#[derive(Debug, Clone)]
struct ErhuCore {
    sr: f32,
    filters_configured: bool,
    active: bool,
    gate: bool,
    nut_delay: FracDelay,
    bridge_delay: FracDelay,
    bridge_lp: f32,
    nut_lp: f32,
    prev_bridge_lp: f32,
    // 64 阶实测最小相位蟒皮琴筒 FIR 卷积缓冲
    ir_buf: [f32; ERHU_IR_LEN],
    ir_pos: usize,
    // 琴筒低频收紧、蟒皮温润主唱区、琴腔去鼻音深谷、细腻歌唱喉音、丝滑保护低通与弓压动态明暗滤波
    body_hp: ErhuBiquad,
    skin_warm_eq: ErhuBiquad,
    nasal_notch: ErhuBiquad,
    singer_eq: ErhuBiquad,
    hair_bp: ErhuBiquad,
    out_lp: ErhuBiquad,
    expr_lp: f32,
    // 音高与滑音状态
    current_f0: f32,
    target_f0: f32,
    porta_coeff: f32,
    scoop_semis: f32,
    scoop_env: f32,
    scoop_decay: f32,
    // 依音势而变的运弓形态参数（0.0 = 柔和叹息渐收，1.0 = 上行强音果断推满）
    note_drive: f32,
    is_legato_note: bool,
    // 拟人化运弓包络
    env: f32,
    attack_coeff: f32,
    release_coeff: f32,
    vel_norm: f32,
    note_age_sec: f32,
    release_age_sec: f32,
    legato_dip: f32,
    legato_dip_decay: f32,
    bow_pos: f32,
    bow_offset: f32,
    // 拟人化压揉曲线
    vib_phase: f32,
    vib_rate_hz: f32,
    vib_depth_cents: f32,
    vib_asym: f32,
    vib_delay_sec: f32,
    vib_env: f32,
    vib_rate_drift: f32,
    // 瞬态与非周期慢漂移
    trans_env: f32,
    trans_decay: f32,
    drift_lp: f32,
    bow_breath_lp: f32,
    rng: u32,
}

impl ErhuCore {
    const fn new(seed: u32) -> Self {
        Self {
            sr: 48_000.0,
            filters_configured: false,
            active: false,
            gate: false,
            nut_delay: FracDelay::new(),
            bridge_delay: FracDelay::new(),
            bridge_lp: 0.0,
            nut_lp: 0.0,
            prev_bridge_lp: 0.0,
            ir_buf: [0.0; ERHU_IR_LEN],
            ir_pos: 0,
            body_hp: ErhuBiquad::identity(),
            skin_warm_eq: ErhuBiquad::identity(),
            nasal_notch: ErhuBiquad::identity(),
            singer_eq: ErhuBiquad::identity(),
            hair_bp: ErhuBiquad::identity(),
            out_lp: ErhuBiquad::identity(),
            expr_lp: 0.0,
            current_f0: 293.66,
            target_f0: 293.66,
            porta_coeff: 0.002,
            scoop_semis: -0.28,
            scoop_env: 0.0,
            scoop_decay: 0.9994,
            note_drive: 0.5,
            is_legato_note: false,
            env: 0.0,
            attack_coeff: 0.0008,
            release_coeff: 0.0005,
            vel_norm: 0.8,
            note_age_sec: 0.0,
            release_age_sec: 0.0,
            legato_dip: 0.0,
            legato_dip_decay: 0.998,
            bow_pos: 0.125,
            bow_offset: 0.001,
            vib_phase: 0.0,
            vib_rate_hz: 5.2,
            vib_depth_cents: 24.0,
            vib_asym: 0.20,
            vib_delay_sec: 0.16,
            vib_env: 0.0,
            vib_rate_drift: 0.0,
            trans_env: 0.0,
            trans_decay: 0.997,
            drift_lp: 0.0,
            bow_breath_lp: 0.0,
            rng: seed,
        }
    }

    fn next_noise(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        ((x as f32) * (1.0 / 2_147_483_648.0)) - 1.0
    }

    fn configure_filters(&mut self, sr: f32) {
        let sr = if sr.is_finite() && sr >= 8_000.0 {
            sr
        } else {
            48_000.0
        };
        if self.filters_configured && (self.sr - sr).abs() < 1e-3 {
            return;
        }
        self.sr = sr;
        self.filters_configured = true;
        // 480 Hz 二阶高通：对齐实测 D4 H1 (-13~-18 dB)，彻底收紧浑浊低频
        self.body_hp.set_highpass(sr, 480.0, 0.72);
        // 640 Hz 温润蟒皮主唱区：让 G4 H2 与高把位 B4/D5 基音如丝绸人声般清甜圆润
        self.skin_warm_eq.set_peaking(sr, 640.0, 1.05, 7.5);
        // 1150 Hz 实测琴腔深谷（对齐真二胡 -18~-23 dB 凹谷），彻底褪去双簧管/鼻音/号角硬感
        self.nasal_notch.set_peaking(sr, 1150.0, 1.45, -8.5);
        // 1660 Hz 细腻歌唱喉音（克制甜美，突出低把位 H5/H6 歌唱感而绝不尖锐刺耳）
        self.singer_eq.set_peaking(sr, 1660.0, 1.75, 3.6);
        // 极微弱弓毛-松香丝绒呼吸带通
        self.hair_bp.set_bandpass(sr, 1850.0, 2.2);
        // 3600 Hz 顺滑低通：对齐真二胡 2.2 kHz 以上陡峭柔和滚降，消除锯齿毛刺
        self.out_lp.set_lowpass(sr, 3600.0, 0.65);
    }

    #[allow(clippy::too_many_arguments)]
    fn note_on(
        &mut self,
        sample_rate: f32,
        f0_hz: f32,
        prev_f0_hz: f32,
        velocity: u8,
        legato: bool,
        attack_ms: f32,
        release_ms: f32,
        portamento_ms: f32,
        bow_pos: f32,
        vib_rate_hz: f32,
        vib_depth_cents: f32,
        vib_delay_ms: f32,
    ) {
        self.configure_filters(sample_rate);
        let f0 = f0_hz.clamp(120.0, self.sr * 0.14);
        self.vel_norm = (f32::from(velocity.clamp(1, 127)) / 127.0).clamp(0.12, 1.0);
        self.bow_pos = bow_pos.clamp(0.10, 0.16);
        self.vib_rate_hz = vib_rate_hz.clamp(3.8, 6.6);
        self.vib_depth_cents = (vib_depth_cents * 1.12).clamp(0.0, 36.0);
        self.vib_delay_sec = (vib_delay_ms.max(65.0) * 0.00075).clamp(0.06, 0.36);

        // 根据本音的力度、音区、上下行音程动态决定运弓性格（0.0 = 柔叹渐收，1.0 = 上行强音果断推满）
        let pitch_step = if prev_f0_hz > 60.0 {
            12.0 * libm::log2f(f0 / prev_f0_hz)
        } else {
            0.0
        };
        let high_reg = ((f0 - 380.0) / 260.0).clamp(0.0, 1.0);
        let step_bias = (pitch_step / 10.0).clamp(-0.35, 0.35);
        self.note_drive =
            ((self.vel_norm - 0.50) * 1.45 + step_bias + 0.18 * high_reg).clamp(0.0, 1.0);

        let atk_s = (attack_ms.max(28.0) * 0.001 * self.sr).max(120.0);
        let rel_s = (release_ms.max(65.0) * 0.001 * self.sr).max(240.0);
        let porta_s = (portamento_ms.max(24.0) * 0.001 * self.sr).max(96.0);
        self.attack_coeff = 1.0 - libm::expf(-2.2 / atk_s);
        self.release_coeff = 1.0 - libm::expf(-3.0 / rel_s);
        self.porta_coeff = 1.0 - libm::expf(-3.0 / porta_s);

        let tr_s = (0.018 * self.sr).max(64.0);
        self.trans_decay = libm::expf(-3.2 / tr_s);
        let sc_s = (0.125 * self.sr).max(96.0);
        self.scoop_decay = libm::expf(-3.0 / sc_s);
        let dip_s = (0.075 * self.sr).max(100.0);
        self.legato_dip_decay = libm::expf(-3.0 / dip_s);

        self.target_f0 = f0;
        self.gate = true;
        self.release_age_sec = 0.0;

        if !legato || !self.active {
            self.is_legato_note = false;
            self.note_age_sec = 0.0;
            self.current_f0 = f0;
            self.nut_delay.reset();
            self.bridge_delay.reset();
            self.bridge_lp = 0.0;
            self.nut_lp = 0.0;
            self.prev_bridge_lp = 0.0;
            self.ir_buf = [0.0; ERHU_IR_LEN];
            self.ir_pos = 0;
            self.body_hp.reset();
            self.skin_warm_eq.reset();
            self.nasal_notch.reset();
            self.singer_eq.reset();
            self.hair_bp.reset();
            self.out_lp.reset();
            self.expr_lp = 0.0;
            self.env = 0.0;
            self.vib_env = 0.0;
            self.vib_phase = 0.0;
            // 仅在非连奏起弓时按音势轻挑入音（下行落音仅微挑 -18c，上行/强音挑 -34c）
            self.scoop_semis = if pitch_step < -1.0 { -0.18 } else { -0.34 };
            self.scoop_env = 1.0;
            self.trans_env = 1.0;
            self.legato_dip = 0.0;
            let seed = 0.008 * self.vel_norm;
            self.nut_delay.push(seed);
        } else {
            // 连奏换音：顺势流淌，仅做轻微换指微韵（14% 轻触，不硬挖深坑、不强造过山车）
            self.is_legato_note = true;
            self.note_age_sec = 0.0;
            self.trans_env = 0.08;
            self.legato_dip = 0.14;
        }
        self.active = true;
    }

    /// 换弓时对旧槽触发约 58 ms 顺滑抬弓余振渐隐（保持原弦继续自然振动，零斜率折角）。
    fn release_for_bow_change(&mut self) {
        self.gate = false;
        let rel_s = (0.058 * self.sr).max(180.0);
        let bow_rel = 1.0 - libm::expf(-3.5 / rel_s);
        if bow_rel > self.release_coeff {
            self.release_coeff = bow_rel;
        }
    }

    fn reset(&mut self) {
        self.active = false;
        self.gate = false;
        self.env = 0.0;
        self.nut_delay.reset();
        self.bridge_delay.reset();
        self.bridge_lp = 0.0;
        self.nut_lp = 0.0;
        self.prev_bridge_lp = 0.0;
        self.ir_buf = [0.0; ERHU_IR_LEN];
        self.ir_pos = 0;
        self.body_hp.reset();
        self.skin_warm_eq.reset();
        self.nasal_notch.reset();
        self.singer_eq.reset();
        self.hair_bp.reset();
        self.out_lp.reset();
        self.expr_lp = 0.0;
    }

    fn note_off(&mut self) {
        self.gate = false;
    }

    #[inline]
    fn process_sample(&mut self) -> f32 {
        if !self.active {
            return 0.0;
        }

        let inv_sr = 1.0 / self.sr;
        self.note_age_sec += inv_sr;

        // 1. 滑音与起音微上挑轨迹
        self.current_f0 += (self.target_f0 - self.current_f0) * self.porta_coeff;
        self.scoop_env = flush_denormal(self.scoop_env * self.scoop_decay);
        self.legato_dip = flush_denormal(self.legato_dip * self.legato_dip_decay);

        // 极低频非周期有机微漂移（完全替代机械正弦波，让每个长音呼吸独一无二）
        let n_white = self.next_noise();
        self.drift_lp = flush_denormal(self.drift_lp + (n_white - self.drift_lp) * 0.00016);
        self.bow_breath_lp =
            flush_denormal(self.bow_breath_lp + (n_white - self.bow_breath_lp) * 0.00009);
        self.vib_rate_drift =
            flush_denormal(self.vib_rate_drift + (n_white - self.vib_rate_drift) * 0.00012);

        // 2. 依音势而变的自然运弓曲线（杜绝千篇一律的机械过山车）：
        //    - 高驱动音（上行大跳 / 强力度高潮）：果断推起并饱满延续渐强（crescendo），久唱不塌；
        //    - 低驱动音（弱起 / 下行落音 / 句尾）：柔和入弦后自然渐收叹息（decrescendo）；
        //    - 连奏经过音：顺势衔接，绝不每个音都重新掉底再爬坡。
        if self.gate {
            let t = self.note_age_sec;
            let d = self.note_drive;
            let swell = if self.is_legato_note {
                // 连奏音：从当前力度顺势微推或缓落，一气呵成
                let base = 0.88 + 0.18 * d;
                let long_drift = if d > 0.55 {
                    // 高潮长连音（如 D5）：后段越唱越饱满舒展
                    1.0 + 0.12 * (1.0 - libm::expf(-t / 0.65))
                } else {
                    // 下行柔连音（如 B4 / E4 / D4）：后段温柔收敛
                    0.68 + 0.32 * libm::expf(-(t - 0.35).max(0.0) / 0.95)
                };
                base * long_drift
            } else {
                // 独立起弓音：根据 note_drive 在“柔叹收束”与“稳健推满”间连续变化
                let start_lvl = 0.34 + 0.24 * d;
                let rise_tau = 0.32 - 0.16 * d;
                let rise = 1.0 - libm::expf(-t / rise_tau);
                let peak_lvl = 0.86 + 0.26 * d;
                // 弱音/下行音从 0.55s 后柔和渐弱叹息；强音/上行音稳健托住，1.1s 后才微收
                let hold_end = 0.52 + 0.58 * d;
                let tail_floor = 0.36 + 0.44 * d;
                let tail_tau = 0.95 + 0.80 * d;
                let taper = tail_floor
                    + (1.0 - tail_floor) * libm::expf(-(t - hold_end).max(0.0) / tail_tau);
                (start_lvl + (peak_lvl - start_lvl) * rise) * taper
            };
            let organic_swell = swell * (1.0 + self.bow_breath_lp * 0.14);
            let target_env =
                (self.vel_norm * organic_swell * (1.0 - self.legato_dip)).clamp(0.05, 1.22);
            self.env += (target_env - self.env) * self.attack_coeff;

            if t >= self.vib_delay_sec {
                let u = ((t - self.vib_delay_sec) / 0.30).clamp(0.0, 1.0);
                let s_curve = u * u * (3.0 - 2.0 * u);
                // 强音揉弦稳步深化，弱音尾段轻柔平息
                let tail_mod = if d > 0.55 {
                    0.85 + 0.15 * (1.0 - libm::expf(-t / 0.70))
                } else {
                    0.50 + 0.50 * libm::expf(-(t - 0.80).max(0.0) / 1.10)
                };
                let target_vib = s_curve * tail_mod;
                self.vib_env += (target_vib - self.vib_env) * (6.2 * inv_sr);
            } else {
                self.vib_env = flush_denormal(self.vib_env * (1.0 - 5.5 * inv_sr));
            }
        } else {
            self.release_age_sec += inv_sr;
            self.env = flush_denormal(self.env * (1.0 - self.release_coeff));
            self.vib_env = flush_denormal(self.vib_env * (1.0 - 5.0 * inv_sr));
        }

        // 3. 拟人化揉弦与尾音微叹坠音（仅在弱收音与抬弓释放时轻叹，强音保持饱满音准）
        let rate_progress = (self.note_age_sec / 0.90).clamp(0.0, 1.0);
        let inst_vib_rate = (self.vib_rate_hz * (0.86 + 0.18 * rate_progress)
            + self.vib_rate_drift * 0.55)
            .clamp(3.4, 6.8);
        self.vib_phase += core::f32::consts::TAU * inst_vib_rate * inv_sr;
        if self.vib_phase >= core::f32::consts::TAU {
            self.vib_phase -= core::f32::consts::TAU;
        }
        let vib_sin = libm::sinf(self.vib_phase);
        let vib_shaped = vib_sin + self.vib_asym * (0.5 * (1.0 + vib_sin) - 0.5);
        let vib_dyn = (0.62 + 0.45 * self.env).clamp(0.50, 1.12);
        let vib_semis = (self.vib_depth_cents / 100.0) * self.vib_env * vib_dyn * vib_shaped;

        let sigh_weight = (1.0 - self.note_drive).clamp(0.15, 1.0);
        let tail_sigh =
            -0.06 * sigh_weight * ((self.note_age_sec - 0.95).max(0.0) / 1.1).clamp(0.0, 1.0)
                - 0.04 * (self.release_age_sec / 0.16).clamp(0.0, 1.0);

        let total_semis =
            self.scoop_semis * self.scoop_env + vib_semis + tail_sigh + self.drift_lp * 0.028;
        let f_inst =
            (self.current_f0 * libm::powf(2.0, total_semis / 12.0)).clamp(110.0, self.sr * 0.14);

        // 无指板指肉阻尼物理：高把位（A4–E5+）有效弦长缩短，指肉对高次谐波吸收更强，音色清甜圆润
        let high_pos = ((f_inst - 380.0) / 260.0).clamp(0.0, 1.0);
        let eff_bow_pos = (self.bow_pos * (1.00 + 0.14 * high_pos)).clamp(0.11, 0.165);

        // 4. 双段延迟线长度（扣除 Lagrange 1.0 样本与反射滤波相位延迟）
        let base_period = (self.sr / f_inst - 1.32).clamp(24.0, (ERHU_BUF_LEN - 12) as f32);
        let bridge_len = (base_period * eff_bow_pos).clamp(3.0, base_period - 4.0);
        let nut_len = (base_period - bridge_len).clamp(4.0, (ERHU_BUF_LEN - 8) as f32);

        let v_nut_in = self.nut_delay.read_lagrange3(nut_len);
        let v_bridge_in = self.bridge_delay.read_lagrange3(bridge_len);

        // 随音高升高自然柔化指肉阻尼，叠加弓压动态明暗联动
        let press_bright =
            (self.env - 0.55).clamp(-0.42, 0.55) * 0.18 + 0.038 * self.vib_env * vib_sin;
        let damp_alpha = (0.62 - 0.24 * high_pos + press_bright).clamp(0.28, 0.78);
        self.nut_lp = flush_denormal(self.nut_lp + (v_nut_in - self.nut_lp) * damp_alpha);
        self.bridge_lp =
            flush_denormal(self.bridge_lp + (v_bridge_in - self.bridge_lp) * (damp_alpha * 0.92));

        let nut_refl = -0.993 * self.nut_lp;
        let bridge_refl = -0.980 * self.bridge_lp;

        // 5. 稳态 Helmholtz 粘滑弓表（保持全程稳锁基频，绝不破音）
        let steady_drive = (0.104 + 0.032 * self.env.clamp(0.0, 1.0)).clamp(0.08, 0.142);
        self.trans_env = flush_denormal(self.trans_env * self.trans_decay);
        let start_nudge = n_white * 0.009 * self.trans_env * self.vel_norm;

        let string_vel = nut_refl + bridge_refl;
        let delta_v = steady_drive - string_vel + start_nudge;

        let slope = (4.6 - 2.0 * self.env.clamp(0.0, 1.0)).clamp(2.4, 4.6);
        let x = (delta_v * slope + self.bow_offset).abs() + 1e-4;
        let refl = libm::powf(x, -4.0).clamp(0.01, 0.98);
        let new_vel = delta_v * refl;

        let to_nut = soft_clip((bridge_refl + new_vel) * 1.35) * (1.0 / 1.35);
        let to_bridge = soft_clip((nut_refl + new_vel) * 1.35) * (1.0 / 1.35);

        self.nut_delay.push(to_nut);
        self.bridge_delay.push(to_bridge);

        // 6. 琴码-蟒皮加速度辐射微分（+6 dB/oct，将弦速转为真实琴皮辐射声压）
        let bridge_accel = self.bridge_lp - 0.72 * self.prev_bridge_lp;
        self.prev_bridge_lp = self.bridge_lp;

        // 极微弱弓毛-松香丝绒触感（经同一琴筒 IR 过滤，无白噪嘶声）
        let hair_tex = self.hair_bp.process(n_white) * (0.0065 + 0.010 * self.trans_env);
        let body_in = self.body_hp.process(bridge_accel * 3.8 + hair_tex);

        // 7. 64 阶实测最小相位蟒皮琴筒 FIR 卷积
        self.ir_buf[self.ir_pos] = flush_denormal(body_in);
        let mut body_out = 0.0_f32;
        let mut idx = self.ir_pos;
        for &tap in &ERHU_BODY_IR {
            body_out += self.ir_buf[idx] * tap;
            idx = (idx + ERHU_IR_LEN - 1) & ERHU_IR_MASK;
        }
        self.ir_pos = (self.ir_pos + 1) & ERHU_IR_MASK;

        let y_warm = self.skin_warm_eq.process(body_out);
        let y_clean = self.nasal_notch.process(y_warm);
        let y_base = self.out_lp.process(self.singer_eq.process(y_clean));

        // 8. 弓压动态明暗滤波：弱奏时柔和暗暖，强奏时清甜舒展
        let dyn_norm = ((self.env - 0.18) / 0.76).clamp(0.0, 1.0);
        let expr_alpha = 0.24 + 0.70 * dyn_norm;
        self.expr_lp = flush_denormal(self.expr_lp + (y_base - self.expr_lp) * expr_alpha);

        let vib_am = 1.0 + 0.075 * self.vib_env * vib_sin + self.bow_breath_lp * 0.05;
        let amp = (self.env * vib_am).clamp(0.0, 1.32);
        let out = self.expr_lp * amp * 0.34;

        if !self.gate && self.env < 1e-4 && out.abs() < 1e-5 {
            self.active = false;
        }
        out
    }
}

/// 二胡双槽乒乓物理建模声部（非连奏换弓无缝交叠余振，连奏单弦平滑滑音，共享木筒空灵余韵）。
#[derive(Debug, Clone)]
pub struct ErhuDwgVoice {
    cores: [ErhuCore; 2],
    active_idx: usize,
    last_f0_hz: f32,
    air: ErhuAirResonator,
}

impl Default for ErhuDwgVoice {
    fn default() -> Self {
        Self::new()
    }
}

impl ErhuDwgVoice {
    /// 创建零堆分配的二胡物理建模声部。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cores: [ErhuCore::new(0x5EED_E4C7), ErhuCore::new(0x9E37_79B9)],
            active_idx: 0,
            last_f0_hz: 0.0,
            air: ErhuAirResonator::new(),
        }
    }

    /// 触发音符（`legato = true` 保持单弦连贯滑音；`legato = false` 触发双槽乒乓无缝换弓）。
    #[allow(clippy::too_many_arguments)]
    pub fn note_on(
        &mut self,
        sample_rate: f32,
        f0_hz: f32,
        velocity: u8,
        legato: bool,
        attack_ms: f32,
        release_ms: f32,
        portamento_ms: f32,
        bow_pos: f32,
        vib_rate_hz: f32,
        vib_depth_cents: f32,
        vib_delay_ms: f32,
    ) {
        let sr = if sample_rate.is_finite() && sample_rate >= 8_000.0 {
            sample_rate
        } else {
            48_000.0
        };
        self.air.configure(sr);
        let prev_f0 = self.last_f0_hz;
        self.last_f0_hz = f0_hz;

        if !legato {
            if self.cores[self.active_idx].active {
                self.cores[self.active_idx].release_for_bow_change();
                self.active_idx ^= 1;
            }
            self.cores[self.active_idx].note_on(
                sr,
                f0_hz,
                prev_f0,
                velocity,
                false,
                attack_ms,
                release_ms,
                portamento_ms,
                bow_pos,
                vib_rate_hz,
                vib_depth_cents,
                vib_delay_ms,
            );
        } else {
            let use_legato = self.cores[self.active_idx].active;
            self.cores[self.active_idx].note_on(
                sr,
                f0_hz,
                prev_f0,
                velocity,
                use_legato,
                attack_ms,
                release_ms,
                portamento_ms,
                bow_pos,
                vib_rate_hz,
                vib_depth_cents,
                vib_delay_ms,
            );
        }
    }

    /// 重置声部状态。
    pub fn reset(&mut self) {
        self.cores[0].reset();
        self.cores[1].reset();
        self.active_idx = 0;
        self.last_f0_hz = 0.0;
        self.air.reset();
    }

    /// 抬弓释放。
    pub fn note_off(&mut self) {
        self.cores[0].note_off();
        self.cores[1].note_off();
    }

    /// 声部是否仍在发声。
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.cores[0].active || self.cores[1].active || self.air.energy > 1e-4
    }

    /// 逐样本渲染单声道二胡物理建模输出。
    #[inline]
    pub fn process_sample(&mut self) -> f32 {
        let a = self.cores[0].process_sample();
        let b = self.cores[1].process_sample();
        let dry = a + b;
        if dry == 0.0 && self.air.energy <= 1e-4 {
            return 0.0;
        }
        soft_clip(self.air.process(dry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erhu_dwg_renders_clean_pitched_sustain_and_slides() {
        let mut v = ErhuDwgVoice::new();
        let sr = 48_000.0;
        v.note_on(
            sr, 293.66, 92, false, 65.0, 120.0, 60.0, 0.125, 5.2, 22.0, 160.0,
        );
        let mut max_amp = 0.0f32;
        let mut rms_acc = 0.0f32;
        let n = 24_000;
        for i in 0..n {
            if i == 12_000 {
                v.note_on(
                    sr, 440.0, 96, true, 65.0, 120.0, 75.0, 0.125, 5.2, 22.0, 160.0,
                );
            }
            let s = v.process_sample();
            assert!(s.is_finite());
            max_amp = max_amp.max(s.abs());
            if i > 6000 {
                rms_acc += s * s;
            }
        }
        let rms = libm::sqrtf(rms_acc / 18_000.0);
        assert!(max_amp > 0.05 && max_amp <= 1.0, "max_amp={max_amp}");
        assert!(rms > 0.02, "rms={rms}");

        v.note_off();
        for _ in 0..144_000 {
            let _ = v.process_sample();
        }
        assert!(!v.is_active(), "voice should deactivate after release");
    }

    #[test]
    fn erhu_dwg_non_legato_bow_change_is_click_free() {
        let mut v = ErhuDwgVoice::new();
        let sr = 48_000.0;
        let freqs = [293.66_f32, 392.0, 587.33, 293.66];
        let mut buf = [0.0_f32; 48_000];
        let triggers = [0_usize, 12_000, 24_000, 36_000];

        for (i, slot) in buf.iter_mut().enumerate() {
            for (idx, &t) in triggers.iter().enumerate() {
                if i == t {
                    v.note_on(
                        sr, freqs[idx], 95, false, 60.0, 130.0, 60.0, 0.125, 5.2, 22.0, 180.0,
                    );
                }
            }
            *slot = v.process_sample();
        }

        // 检查每次非连奏换弓边界附近（±20 样本）的 3 阶差分相对稳态基线无异常抬升（杜绝斜率折角“啪”声）
        for &t in &triggers[1..] {
            let mut base_d3 = 0.0_f32;
            for i in (t - 3000)..(t - 600) {
                let d3 = (buf[i + 2] - 3.0 * buf[i + 1] + 3.0 * buf[i] - buf[i - 1]).abs();
                base_d3 = base_d3.max(d3);
            }
            let mut max_d3 = 0.0_f32;
            for i in (t - 20)..(t + 20) {
                let d3 = (buf[i + 2] - 3.0 * buf[i + 1] + 3.0 * buf[i] - buf[i - 1]).abs();
                max_d3 = max_d3.max(d3);
            }
            assert!(
                max_d3 < 0.015 && max_d3 <= base_d3 * 1.35 + 1e-4,
                "click detected near bow change at sample {t}: max_d3={max_d3}, base_d3={base_d3}"
            );
        }
    }
}
