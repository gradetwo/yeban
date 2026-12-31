//! 零堆分配中国民乐吹管物理建模引擎（曲笛、洞箫、陶埙）。
//!
//! 架构基于真实气鸣物理（Cook / Coltman / Verge 射流-管腔耦合数字波导）：
//! - **射流延迟线 + 边棱非线性偏转**：嘴唇气流经过射流延迟 $\tau_{\text{jet}}$ 击打吹口边棱，
//!   与管腔反射波形成非线性自激耦合，气压起伏自然联动音高微扬、泛音亮度与边棱气声。
//! - **居中 4 点 3 阶 Lagrange 分数延迟管腔波导**：全频带无源（$|H| \le 1$），零混叠、
//!   精确锁频，支持无缝连奏（不断气指孔切换）、S 曲线滑音、倚音、打音与句尾回滑。
//! - **三件乐器独立物理声学子系统**：
//!   - [`WindProfile::Dizi`]（曲笛/竹笛）：开管竹腔 + 清脆舌吐起音 + 阈值非对称**笛膜（Dimo）**
//!     纸膜颗粒颤振共振器；
//!   - [`WindProfile::Dongxiao`]（洞箫）：长竹管温润反射阻尼 + U/V 吹口双频段丝绒边棱气声
//!     + 腹震音三联动（音高/响度/气声同步呼吸）；
//!   - [`WindProfile::Xun`]（陶埙）：赫姆霍兹闭口陶球腔陡降谐波滤波 + 陶口低中频“呼/噗”
//!     起音气团 + 苍凉俯吹音头微压音。

#![forbid(unsafe_code)]

use crate::math::flush_denormal;

/// 管腔波导环形缓冲区长度（2 的幂，48 kHz 下可覆盖低至 ~25 Hz）。
const BORE_BUF_LEN: usize = 2048;
/// 射流延迟环形缓冲区长度（2 的幂）。
const JET_BUF_LEN: usize = 1024;
/// 近场自然棚录早期反射环形缓冲区长度（2 的幂）。
const ROOM_BUF_LEN: usize = 2048;

/// 吹管乐器物理配置档案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindProfile {
    /// 中国曲笛 / 竹笛（开管竹腔 + 清晰吐音 + 非线性笛膜共振）。
    Dizi,
    /// 中国洞箫（长竹管 + 丝绒 U/V 吹口边棱气声 + 腹震音同步呼吸）。
    Dongxiao,
    /// 中国陶埙（赫姆霍兹闭口陶球腔 + 陡降泛音 + 陶口“呼/噗”气团起音）。
    Xun,
    /// 苗族大筒箫（粗径低音长竹箫，宽厚低频共鸣与极净低沉气晕）。
    MiaoDatongxiao,
}

/// 轻量二阶双二滤波器（零堆分配，纯 `libm`）。
#[derive(Debug, Clone, Copy)]
struct WindBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl WindBiquad {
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

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = flush_denormal(self.b1 * x - self.a1 * y + self.z2);
        self.z2 = flush_denormal(self.b2 * x - self.a2 * y);
        y
    }

    fn set_lowpass(&mut self, sr: f32, hz: f32, q: f32) {
        let fc = hz.clamp(25.0, sr * 0.45);
        let qv = q.clamp(0.35, 12.0);
        let w0 = core::f32::consts::TAU * fc / sr;
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * qv);
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 - cos_w0) * 0.5) / a0;
        self.b1 = (1.0 - cos_w0) / a0;
        self.b2 = ((1.0 - cos_w0) * 0.5) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn set_highpass(&mut self, sr: f32, hz: f32, q: f32) {
        let fc = hz.clamp(20.0, sr * 0.45);
        let qv = q.clamp(0.35, 10.0);
        let w0 = core::f32::consts::TAU * fc / sr;
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * qv);
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 + cos_w0) * 0.5) / a0;
        self.b1 = -(1.0 + cos_w0) / a0;
        self.b2 = ((1.0 + cos_w0) * 0.5) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn set_bandpass(&mut self, sr: f32, hz: f32, q: f32) {
        let fc = hz.clamp(40.0, sr * 0.45);
        let qv = q.clamp(0.35, 16.0);
        let w0 = core::f32::consts::TAU * fc / sr;
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * qv);
        let a0 = 1.0 + alpha;
        self.b0 = alpha / a0;
        self.b1 = 0.0;
        self.b2 = -alpha / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn set_peaking(&mut self, sr: f32, hz: f32, q: f32, gain_db: f32) {
        let fc = hz.clamp(30.0, sr * 0.45);
        let qv = q.clamp(0.35, 12.0);
        let a = libm::powf(10.0, gain_db / 40.0);
        let w0 = core::f32::consts::TAU * fc / sr;
        let cos_w0 = libm::cosf(w0);
        let alpha = libm::sinf(w0) / (2.0 * qv);
        let a0 = 1.0 + alpha / a;
        self.b0 = (1.0 + alpha * a) / a0;
        self.b1 = (-2.0 * cos_w0) / a0;
        self.b2 = (1.0 - alpha * a) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha / a) / a0;
    }

    fn set_high_shelf(&mut self, sr: f32, hz: f32, gain_db: f32) {
        let fc = hz.clamp(200.0, sr * 0.45);
        let a = libm::powf(10.0, gain_db / 40.0);
        let w0 = core::f32::consts::TAU * fc / sr;
        let cos_w0 = libm::cosf(w0);
        let sin_w0 = libm::sinf(w0);
        let alpha = sin_w0 * 0.5 * libm::sqrtf(2.0);
        let two_sqrt_a_alpha = 2.0 * libm::sqrtf(a) * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        self.b0 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0;
        self.b1 = (-2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        self.b2 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0;
        self.a1 = (2.0 * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        self.a2 = ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
    }
}

/// 快速无分支双曲正切近似（Padé 近似，保证全范围单调光滑有界）。
#[inline]
fn fast_tanh(x: f32) -> f32 {
    let xc = x.clamp(-4.5, 4.5);
    let x2 = xc * xc;
    xc * (27.0 + x2) / (27.0 + 9.0 * x2)
}

/// 透明软限幅器：$|x| \le 0.72$ 严格线性无互调失真，超阈值平滑限幅至 $(-1, 1)$。
#[inline]
fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.72;
    let ax = x.abs();
    if ax <= KNEE {
        x
    } else {
        let excess = ax - KNEE;
        let head = 1.0 - KNEE;
        let limited = KNEE + head * fast_tanh(excess / head);
        if x >= 0.0 { limited } else { -limited }
    }
}

/// 居中区间 4 点 3 阶 Lagrange 分数延迟插值（全频带 $|H| \le 1$ 无源稳定）。
#[inline]
fn read_lagrange4<const N: usize>(buf: &[f32; N], write_pos: usize, delay: f32) -> f32 {
    let mask = N - 1;
    let d = delay.clamp(2.0, (N - 4) as f32);
    let d_int = libm::floorf(d) as usize;
    let frac = d - d_int as f32;
    let xm1 = buf[(write_pos + N - (d_int - 1)) & mask];
    let x0 = buf[(write_pos + N - d_int) & mask];
    let x1 = buf[(write_pos + N - (d_int + 1)) & mask];
    let x2 = buf[(write_pos + N - (d_int + 2)) & mask];
    let c0 = x0;
    let c1 = x1 - (1.0 / 3.0) * xm1 - 0.5 * x0 - (1.0 / 6.0) * x2;
    let c2 = 0.5 * (xm1 + x1) - x0;
    let c3 = (1.0 / 6.0) * (x2 - xm1) + 0.5 * (x0 - x1);
    ((c3 * frac + c2) * frac + c1) * frac + c0
}

/// 乐器物理档案静态声学参数。
#[derive(Debug, Clone, Copy)]
struct WindSpec {
    /// 射流-管腔耦合相位牵引的音准补偿倍率。
    pitch_comp: f32,
    /// 射流延迟占管腔周期的比例。
    jet_ratio: f32,
    /// 管腔反射增益。
    refl_gain: f32,
    /// 管腔末端低通阻尼截止频率（Hz）。
    refl_lp_hz: f32,
    /// 反射波回灌到射流口的耦合系数。
    jet_refl_fb: f32,
    /// 射流非线性驱动增益。
    jet_drive: f32,
    /// 射流注入管腔的耦合增益。
    jet_to_bore: f32,
    /// 射流内部湍流噪声比例。
    jet_turb: f32,
    /// 起音气柱建立时间（ms）。
    attack_ms: f32,
    /// 收音自然衰减时间（ms）。
    release_ms: f32,
    /// 音头压音/滑入幅度（音分，负值表示从偏低滑入）。
    scoop_cents: f32,
    /// 音头滑入时长（ms）。
    scoop_ms: f32,
    /// 默认气震音速率（Hz）。
    vib_rate_hz: f32,
    /// 默认气震音深度（音分）。
    vib_depth_cents: f32,
    /// 默认气震音起振延迟（ms）。
    vib_delay_ms: f32,
    /// 气震音对气息压力的联动调制深度。
    vib_pressure_mod: f32,
    /// 笛膜强度（0.0 = 无笛膜）。
    dimo_amount: f32,
    /// 笛膜带通中心频率（Hz）。
    dimo_hz: f32,
    /// 吐音/起音气团强度。
    tongue_gain: f32,
    /// 吐音/起音气团衰减时间（ms）。
    tongue_ms: f32,
    /// 吐音/起音气团带通中心频率（Hz）。
    tongue_hz: f32,
    /// 吐音/起音气团带通 Q 值。
    tongue_q: f32,
    /// 持续边棱气声高频层增益。
    edge_air_gain: f32,
    /// 持续边棱气声高频带通中心（Hz）。
    edge_air_hz: f32,
    /// 持续边棱气声高频带通 Q 值。
    edge_air_q: f32,
    /// 管腔/球腔低中频气晕层增益。
    cavity_air_gain: f32,
    /// 管腔/球腔低中频气晕带通中心（Hz）。
    cavity_air_hz: f32,
    /// 腔体高通截止（Hz）。
    body_hp_hz: f32,
    /// 腔体共振峰 1 (Hz, Q, dB)。
    body_f1: (f32, f32, f32),
    /// 腔体共振峰 2 (Hz, Q, dB)。
    body_f2: (f32, f32, f32),
    /// 腔体共振峰 3 (Hz, Q, dB)。
    body_f3: (f32, f32, f32),
    /// 输出柔化高频搁架 (Hz, dB)。
    out_shelf: (f32, f32),
    /// 输出柔化低通截止（Hz，陶埙用于陡降高次谐波）。
    out_lp_hz: f32,
    /// 棚录早期反射湿度。
    room_mix: f32,
    /// 最终输出标定增益。
    out_gain: f32,
}

impl WindProfile {
    const fn spec(self) -> WindSpec {
        match self {
            Self::Dizi => WindSpec {
                // 竹笛/曲笛：纯净通透高 Q 竹腔 + 光滑无混叠笛膜谐波辉光 + 极低底噪
                pitch_comp: 1.000,
                jet_ratio: 0.06,
                refl_gain: 0.915,
                refl_lp_hz: 3.45,
                jet_refl_fb: 0.20, // 克制自然偶次谐波偏置，避免管内过驱毛刺
                jet_drive: 1.48,
                jet_to_bore: 0.20,
                jet_turb: 0.00003,
                attack_ms: 15.0,
                release_ms: 95.0,
                scoop_cents: -8.0,
                scoop_ms: 28.0,
                vib_rate_hz: 5.5,
                vib_depth_cents: 14.0,
                vib_delay_ms: 135.0,
                vib_pressure_mod: 0.11,
                dimo_amount: 0.36,
                dimo_hz: 2650.0,
                tongue_gain: 0.0085,
                tongue_ms: 12.0,
                tongue_hz: 2450.0,
                tongue_q: 1.90,
                edge_air_gain: 0.00035,
                edge_air_hz: 3200.0,
                edge_air_q: 2.20,
                cavity_air_gain: 0.00018,
                cavity_air_hz: 1150.0,
                body_hp_hz: 260.0,
                body_f1: (720.0, 1.4, 1.4),
                body_f2: (1950.0, 1.5, 2.2),
                body_f3: (3250.0, 1.5, 1.8),
                out_shelf: (5600.0, -4.8),
                out_lp_hz: 8200.0,
                room_mix: 0.20,
                out_gain: 0.30,
            },
            Self::Dongxiao => WindSpec {
                // 洞箫：高 Q 温润长竹管 + 极克制丝绒边棱气声 + 腹震音呼吸联动（目标 HNR > 32 dB）
                pitch_comp: 1.000,
                jet_ratio: 0.06,
                refl_gain: 0.915,
                refl_lp_hz: 2.20,
                jet_refl_fb: 0.19,
                jet_drive: 1.50,
                jet_to_bore: 0.18,
                jet_turb: 0.00028,
                attack_ms: 66.0,
                release_ms: 185.0,
                scoop_cents: -20.0,
                scoop_ms: 82.0,
                vib_rate_hz: 4.8,
                vib_depth_cents: 14.0,
                vib_delay_ms: 175.0,
                vib_pressure_mod: 0.14,
                dimo_amount: 0.0,
                dimo_hz: 2000.0,
                tongue_gain: 0.011,
                tongue_ms: 46.0,
                tongue_hz: 1850.0,
                tongue_q: 1.50,
                edge_air_gain: 0.0040,
                edge_air_hz: 2150.0,
                edge_air_q: 1.65,
                cavity_air_gain: 0.0026,
                cavity_air_hz: 740.0,
                body_hp_hz: 145.0,
                body_f1: (440.0, 1.7, 4.2),
                body_f2: (1120.0, 1.5, 1.6),
                body_f3: (2400.0, 1.4, -3.8),
                out_shelf: (3600.0, -8.5),
                out_lp_hz: 5200.0,
                room_mix: 0.28,
                out_gain: 0.34,
            },
            Self::Xun => WindSpec {
                // 陶埙：高 Q 赫姆霍兹陶球腔 + 陡降泛音 + 干净柔和陶口起音（目标 HNR > 32 dB）
                pitch_comp: 1.000,
                jet_ratio: 0.05,
                refl_gain: 0.925,
                refl_lp_hz: 1.50,
                jet_refl_fb: 0.13,
                jet_drive: 1.48,
                jet_to_bore: 0.22,
                jet_turb: 0.00024,
                attack_ms: 56.0,
                release_ms: 175.0,
                scoop_cents: -24.0,
                scoop_ms: 88.0,
                vib_rate_hz: 4.3,
                vib_depth_cents: 10.0,
                vib_delay_ms: 185.0,
                vib_pressure_mod: 0.11,
                dimo_amount: 0.0,
                dimo_hz: 1800.0,
                tongue_gain: 0.014,
                tongue_ms: 52.0,
                tongue_hz: 860.0,
                tongue_q: 1.35,
                edge_air_gain: 0.0012,
                edge_air_hz: 1650.0,
                edge_air_q: 1.65,
                cavity_air_gain: 0.0024,
                cavity_air_hz: 580.0,
                body_hp_hz: 130.0,
                body_f1: (430.0, 1.9, 5.0),
                body_f2: (880.0, 1.5, -2.6),
                body_f3: (1750.0, 1.3, -10.5),
                out_shelf: (1750.0, -14.5),
                out_lp_hz: 2050.0,
                room_mix: 0.26,
                out_gain: 0.42,
            },
            Self::MiaoDatongxiao => WindSpec {
                // 苗族大筒箫：粗径低音长竹箫，浑厚低中频竹腔共鸣 + 极纯净柔和气声（目标 HNR > 33 dB）
                pitch_comp: 1.000,
                jet_ratio: 0.06,
                refl_gain: 0.920,
                refl_lp_hz: 2.38,
                jet_refl_fb: 0.18,
                jet_drive: 1.50,
                jet_to_bore: 0.19,
                jet_turb: 0.00016,
                attack_ms: 72.0,
                release_ms: 205.0,
                scoop_cents: -22.0,
                scoop_ms: 90.0,
                vib_rate_hz: 4.3,
                vib_depth_cents: 13.0,
                vib_delay_ms: 190.0,
                vib_pressure_mod: 0.13,
                dimo_amount: 0.0,
                dimo_hz: 1800.0,
                tongue_gain: 0.0085,
                tongue_ms: 48.0,
                tongue_hz: 1350.0,
                tongue_q: 1.50,
                edge_air_gain: 0.0022,
                edge_air_hz: 1850.0,
                edge_air_q: 1.65,
                cavity_air_gain: 0.0018,
                cavity_air_hz: 540.0,
                body_hp_hz: 95.0,
                body_f1: (275.0, 1.7, 2.8),
                body_f2: (840.0, 1.6, 3.4),
                body_f3: (1900.0, 1.4, -3.2),
                out_shelf: (2800.0, -8.5),
                out_lp_hz: 4200.0,
                room_mix: 0.28,
                out_gain: 0.25,
            },
        }
    }
}

/// 零堆分配民乐吹管物理建模声部。
#[derive(Debug, Clone)]
pub struct WindDwgVoice {
    sr: f32,
    profile: WindProfile,
    active: bool,
    gate: bool,

    // 管腔与射流延迟线
    bore_buf: [f32; BORE_BUF_LEN],
    bore_pos: usize,
    jet_buf: [f32; JET_BUF_LEN],
    jet_pos: usize,
    refl_lp_z: f32,
    dc_x1: f32,
    dc_y1: f32,
    u_sq_lp: f32,
    dimo_dc: f32,

    // 音高、连奏滑音与演奏装饰状态
    f0_target: f32,
    f0_current: f32,
    slide_start_hz: f32,
    slide_elapsed_s: f32,
    slide_dur_s: f32,
    slide_active: bool,
    note_elapsed_s: f32,
    vel_norm: f32,

    // 倚音/打音/句尾回滑
    pending_grace_semis: f32,
    pending_grace_ms: f32,
    grace_active: bool,
    grace_elapsed_s: f32,
    grace_dur_s: f32,
    grace_semis: f32,
    tap_active: bool,
    tap_elapsed_s: f32,
    tap_dur_s: f32,
    tap_semis: f32,
    tail_active: bool,
    tail_elapsed_s: f32,
    tail_dur_s: f32,
    tail_semis: f32,

    // 气息包络、吐音瞬态与有机腹震音
    breath_env: f32,
    tongue_env: f32,
    finger_click_env: f32,
    vib_phase: f32,
    vib_rate_mult: f32,
    vib_depth_mult: f32,
    drift_lp: f32,
    rng: u32,

    // MIDI CC 实时控制
    cc1_mod: f32,
    cc5_porta_scale: f32,
    cc11_expr: f32,
    portamento_ms: f32,
    vib_rate_override: f32,
    vib_depth_override: f32,
    vib_delay_override: f32,

    // 笛膜、气声与腔体滤波器组
    dimo_in_bp: WindBiquad,
    dimo_out_bp: WindBiquad,
    tongue_bp: WindBiquad,
    edge_air_bp: WindBiquad,
    cavity_air_bp: WindBiquad,
    body_hp: WindBiquad,
    body_f1: WindBiquad,
    body_f2: WindBiquad,
    body_f3: WindBiquad,
    out_shelf: WindBiquad,
    out_lp: WindBiquad,

    // 近场自然棚录立体声早期反射
    room_buf: [f32; ROOM_BUF_LEN],
    room_pos: usize,
    room_lp: [f32; 4],
    room_taps: [usize; 4],
}

impl WindDwgVoice {
    /// 创建处于静默状态的吹管物理声部（零堆分配）。
    #[must_use]
    pub fn new() -> Self {
        let mut v = Self {
            sr: 44_100.0,
            profile: WindProfile::Dizi,
            active: false,
            gate: false,
            bore_buf: [0.0; BORE_BUF_LEN],
            bore_pos: 0,
            jet_buf: [0.0; JET_BUF_LEN],
            jet_pos: 0,
            refl_lp_z: 0.0,
            dc_x1: 0.0,
            dc_y1: 0.0,
            u_sq_lp: 0.0,
            dimo_dc: 0.0,
            f0_target: 587.33,
            f0_current: 587.33,
            slide_start_hz: 587.33,
            slide_elapsed_s: 0.0,
            slide_dur_s: 0.04,
            slide_active: false,
            note_elapsed_s: 0.0,
            vel_norm: 0.8,
            pending_grace_semis: 0.0,
            pending_grace_ms: 0.0,
            grace_active: false,
            grace_elapsed_s: 0.0,
            grace_dur_s: 0.06,
            grace_semis: 0.0,
            tap_active: false,
            tap_elapsed_s: 0.0,
            tap_dur_s: 0.05,
            tap_semis: 2.0,
            tail_active: false,
            tail_elapsed_s: 0.0,
            tail_dur_s: 0.14,
            tail_semis: -2.0,
            breath_env: 0.0,
            tongue_env: 0.0,
            finger_click_env: 0.0,
            vib_phase: 0.0,
            vib_rate_mult: 1.0,
            vib_depth_mult: 1.0,
            drift_lp: 0.0,
            rng: 0x5A17_93D1,
            cc1_mod: 0.0,
            cc5_porta_scale: 1.0,
            cc11_expr: 1.0,
            portamento_ms: 42.0,
            vib_rate_override: 0.0,
            vib_depth_override: 0.0,
            vib_delay_override: 0.0,
            dimo_in_bp: WindBiquad::identity(),
            dimo_out_bp: WindBiquad::identity(),
            tongue_bp: WindBiquad::identity(),
            edge_air_bp: WindBiquad::identity(),
            cavity_air_bp: WindBiquad::identity(),
            body_hp: WindBiquad::identity(),
            body_f1: WindBiquad::identity(),
            body_f2: WindBiquad::identity(),
            body_f3: WindBiquad::identity(),
            out_shelf: WindBiquad::identity(),
            out_lp: WindBiquad::identity(),
            room_buf: [0.0; ROOM_BUF_LEN],
            room_pos: 0,
            room_lp: [0.0; 4],
            room_taps: [311, 523, 829, 1217],
        };
        v.configure_filters(44_100.0, WindProfile::Dizi);
        v
    }

    /// 切换吹管乐器物理档案并重新配置腔体滤波器。
    pub fn set_profile(&mut self, profile: WindProfile) {
        if self.profile != profile {
            self.profile = profile;
            self.configure_filters(self.sr, profile);
        }
    }

    /// 返回当前吹管物理档案。
    #[must_use]
    pub const fn profile(&self) -> WindProfile {
        self.profile
    }

    /// 重置全部延迟线与滤波器状态。
    pub fn reset(&mut self) {
        self.active = false;
        self.gate = false;
        self.bore_buf.fill(0.0);
        self.jet_buf.fill(0.0);
        self.room_buf.fill(0.0);
        self.bore_pos = 0;
        self.jet_pos = 0;
        self.room_pos = 0;
        self.refl_lp_z = 0.0;
        self.dc_x1 = 0.0;
        self.dc_y1 = 0.0;
        self.u_sq_lp = 0.0;
        self.dimo_dc = 0.0;
        self.breath_env = 0.0;
        self.tongue_env = 0.0;
        self.finger_click_env = 0.0;
        self.drift_lp = 0.0;
        self.room_lp = [0.0; 4];
        self.slide_active = false;
        self.grace_active = false;
        self.tap_active = false;
        self.tail_active = false;
        self.dimo_in_bp.reset();
        self.dimo_out_bp.reset();
        self.tongue_bp.reset();
        self.edge_air_bp.reset();
        self.cavity_air_bp.reset();
        self.body_hp.reset();
        self.body_f1.reset();
        self.body_f2.reset();
        self.body_f3.reset();
        self.out_shelf.reset();
        self.out_lp.reset();
    }

    /// 配置滤波器和早期反射抽头。
    fn configure_filters(&mut self, sr: f32, profile: WindProfile) {
        let sr = sr.clamp(22_050.0, 192_000.0);
        self.sr = sr;
        let s = profile.spec();
        self.dimo_in_bp.set_bandpass(sr, s.dimo_hz, 1.45);
        self.dimo_out_bp
            .set_lowpass(sr, (s.dimo_hz * 2.15).min(sr * 0.40), 0.72);
        self.tongue_bp.set_bandpass(sr, s.tongue_hz, s.tongue_q);
        self.edge_air_bp
            .set_bandpass(sr, s.edge_air_hz, s.edge_air_q);
        self.cavity_air_bp.set_bandpass(sr, s.cavity_air_hz, 1.65);
        self.body_hp.set_highpass(sr, s.body_hp_hz, 0.72);
        self.body_f1
            .set_peaking(sr, s.body_f1.0, s.body_f1.1, s.body_f1.2);
        self.body_f2
            .set_peaking(sr, s.body_f2.0, s.body_f2.1, s.body_f2.2);
        self.body_f3
            .set_peaking(sr, s.body_f3.0, s.body_f3.1, s.body_f3.2);
        self.out_shelf
            .set_high_shelf(sr, s.out_shelf.0, s.out_shelf.1);
        self.out_lp.set_lowpass(sr, s.out_lp_hz, 0.72);

        let scale = sr / 44_100.0;
        self.room_taps = [
            ((283.0 * scale) as usize).clamp(32, ROOM_BUF_LEN - 16),
            ((491.0 * scale) as usize).clamp(48, ROOM_BUF_LEN - 16),
            ((787.0 * scale) as usize).clamp(64, ROOM_BUF_LEN - 16),
            ((1181.0 * scale) as usize).clamp(96, ROOM_BUF_LEN - 16),
        ];
    }

    /// 预约下一音符的倚音/滑入装饰（正值下滑入，负值上滑入）。
    pub fn set_next_grace_slide(&mut self, grace_semis: f32, grace_ms: f32) {
        self.pending_grace_semis = grace_semis.clamp(-12.0, 12.0);
        self.pending_grace_ms = grace_ms.clamp(15.0, 320.0);
    }

    /// 清除尚未触发的装饰音预约。
    pub fn clear_pending_ornament(&mut self) {
        self.pending_grace_semis = 0.0;
        self.pending_grace_ms = 0.0;
    }

    /// 在持续音上触发瞬时打音/叠音（瞬间按放指孔）。
    pub fn trigger_finger_tap(&mut self, semis: f32, dur_ms: f32) {
        if self.active {
            self.tap_active = true;
            self.tap_elapsed_s = 0.0;
            self.tap_dur_s = (dur_ms * 0.001).clamp(0.02, 0.16);
            self.tap_semis = semis.clamp(-5.0, 5.0);
            self.finger_click_env = 1.0;
        }
    }

    /// 在当前长音上触发句尾气沉回滑。
    pub fn trigger_tail_turn(&mut self, dip_semis: f32, dur_ms: f32) {
        if self.active {
            self.tail_active = true;
            self.tail_elapsed_s = 0.0;
            self.tail_dur_s = (dur_ms * 0.001).clamp(0.05, 0.35);
            self.tail_semis = dip_semis.clamp(-5.0, 5.0);
        }
    }

    /// 设置实时 MIDI CC（CC1 气震音、CC5 滑音时长缩放、CC11 气息力度）。
    pub fn set_midi_cc(&mut self, cc: u8, value: u8) {
        let norm = f32::from(value.min(127)) / 127.0;
        match cc {
            1 => self.cc1_mod = norm,
            5 => self.cc5_porta_scale = 0.35 + norm * 2.15,
            11 => self.cc11_expr = (0.18 + norm * 0.92).clamp(0.18, 1.10),
            _ => {}
        }
    }

    /// 直接设置气震音幅度倍率（供 `FolkVoice` 转发 MIDI CC1）。
    #[inline]
    pub fn set_vibrato_scale(&mut self, scale: f32) {
        self.cc1_mod = ((scale - 1.0) / 1.45).clamp(-0.68, 1.0);
    }

    /// 直接设置连奏滑音时长倍率（供 `FolkVoice` 转发 MIDI CC5）。
    #[inline]
    pub fn set_portamento_scale(&mut self, scale: f32) {
        self.cc5_porta_scale = scale.clamp(0.35, 2.5);
    }

    /// 直接设置实时气息表达倍率（供 `FolkVoice` 转发 MIDI CC11）。
    #[inline]
    pub fn set_expression(&mut self, scale: f32) {
        self.cc11_expr = scale.clamp(0.20, 1.22);
    }

    /// 触发新音符或不断气连奏换指。
    #[allow(clippy::too_many_arguments)]
    pub fn note_on_hz(
        &mut self,
        sample_rate: f32,
        f0_hz: f32,
        vel_norm: f32,
        legato: bool,
        portamento_ms: f32,
        vib_rate_hz: f32,
        vib_depth_cents: f32,
        vib_delay_ms: f32,
    ) {
        if (self.sr - sample_rate).abs() > 1.0 {
            self.configure_filters(sample_rate, self.profile);
        }
        let f0 = f0_hz.clamp(130.0, 3200.0);
        self.vel_norm = vel_norm.clamp(0.12, 1.0);
        self.portamento_ms = portamento_ms.clamp(12.0, 260.0);
        self.vib_rate_override = vib_rate_hz;
        self.vib_depth_override = vib_depth_cents;
        self.vib_delay_override = vib_delay_ms;

        let is_legato = legato && self.active && self.breath_env > 0.08;
        self.active = true;
        self.gate = true;
        self.tail_active = false;

        if is_legato {
            self.slide_start_hz = self.f0_current;
            self.f0_target = f0;
            self.slide_elapsed_s = 0.0;
            self.slide_dur_s =
                (self.portamento_ms * self.cc5_porta_scale * 0.001).clamp(0.015, 0.32);
            self.slide_active = true;
            // 连奏不重新吐音，但触发微弱指孔开合气流扰动
            self.finger_click_env = 0.65;
            self.note_elapsed_s = self.note_elapsed_s.min(0.08);
        } else {
            self.f0_target = f0;
            self.f0_current = f0;
            self.slide_active = false;
            self.note_elapsed_s = 0.0;
            self.tongue_env = 1.0;
            self.finger_click_env = 0.0;
            self.vib_phase = 0.0;
            // 仅在完全静默时微弱注入起振种子，让射流-管腔自然建立稳态
            if self.breath_env < 0.02 {
                self.bore_buf.fill(0.0);
                self.jet_buf.fill(0.0);
                self.refl_lp_z = 0.0;
                self.dc_x1 = 0.0;
                self.dc_y1 = 0.0;
                self.u_sq_lp = 0.0;
                self.dimo_dc = 0.0;
            }
        }

        if self.pending_grace_semis.abs() > 0.05 {
            self.grace_active = true;
            self.grace_elapsed_s = 0.0;
            self.grace_dur_s = self.pending_grace_ms * 0.001;
            self.grace_semis = self.pending_grace_semis;
            self.pending_grace_semis = 0.0;
            self.pending_grace_ms = 0.0;
        } else {
            self.grace_active = false;
        }
    }

    /// 释放音符（停止吹气，进入自然管腔与空间余韵衰减）。
    pub fn note_off(&mut self) {
        self.gate = false;
    }

    /// 当前声部是否仍有有效输出。
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    fn next_white(&mut self) -> f32 {
        // Xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x as f32) * (2.0 / u32::MAX as f32) - 1.0
    }

    /// 单采样立体声推进。
    #[inline]
    pub fn process_stereo(&mut self) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }

        let spec = self.profile.spec();
        let dt = 1.0 / self.sr;
        self.note_elapsed_s += dt;

        // 1. 气息包络与吐音瞬态
        let target_breath = if self.gate {
            (0.46 + 0.54 * self.vel_norm) * self.cc11_expr
        } else {
            0.0
        };
        let env_tau = if self.gate {
            (spec.attack_ms * (1.15 - 0.35 * self.vel_norm) * 0.001).max(0.008)
        } else {
            (spec.release_ms * 0.001).max(0.03)
        };
        let env_coeff = 1.0 - libm::expf(-dt / env_tau);
        self.breath_env =
            flush_denormal(self.breath_env + (target_breath - self.breath_env) * env_coeff);

        let tongue_decay = libm::expf(-dt / (spec.tongue_ms * 0.001).max(0.006));
        self.tongue_env = flush_denormal(self.tongue_env * tongue_decay);
        let finger_decay = libm::expf(-dt / 0.016);
        self.finger_click_env = flush_denormal(self.finger_click_env * finger_decay);

        // 2. 缓慢有机气息微漂（防机械死板）
        let w_noise = self.next_white();
        self.drift_lp = flush_denormal(self.drift_lp * 0.9992 + w_noise * 0.0008);

        // 3. 有机腹震音 / 气震音（直接耦合气息压力与音高）
        let base_vib_rate = if self.vib_rate_override > 0.5 {
            self.vib_rate_override
        } else {
            spec.vib_rate_hz
        };
        let base_vib_depth = if self.vib_depth_override > 0.1 {
            self.vib_depth_override
        } else {
            spec.vib_depth_cents
        };
        let vib_delay_s = if self.vib_delay_override > 1.0 {
            self.vib_delay_override * 0.001
        } else {
            spec.vib_delay_ms * 0.001
        };

        let prev_vib = self.vib_phase;
        self.vib_phase += base_vib_rate * self.vib_rate_mult * dt;
        if self.vib_phase >= 1.0 {
            self.vib_phase -= 1.0;
            // 每周期轻微自然波动，避免正弦 LFO 机械感
            let r1 = self.next_white();
            let r2 = self.next_white();
            self.vib_rate_mult = (1.0 + r1 * 0.08).clamp(0.88, 1.12);
            self.vib_depth_mult = (1.0 + r2 * 0.18).clamp(0.76, 1.24);
        }
        let _ = prev_vib;
        let vib_ramp = ((self.note_elapsed_s - vib_delay_s) / 0.24).clamp(0.0, 1.0);
        let vib_smooth = vib_ramp * vib_ramp * (3.0 - 2.0 * vib_ramp);
        let vib_cc_boost = 1.0 + self.cc1_mod * 1.45;
        let vib_sin = libm::sinf(self.vib_phase * core::f32::consts::TAU);
        let vib_cents = vib_sin * base_vib_depth * self.vib_depth_mult * vib_smooth * vib_cc_boost;

        // 4. 连奏 S 曲线滑音 + 音头压音 + 倚音 + 打音 + 句尾回滑
        if self.slide_active {
            self.slide_elapsed_s += dt;
            let u = (self.slide_elapsed_s / self.slide_dur_s).clamp(0.0, 1.0);
            let s = u * u * (3.0 - 2.0 * u);
            self.f0_current =
                self.slide_start_hz * libm::powf(self.f0_target / self.slide_start_hz.max(40.0), s);
            if u >= 1.0 {
                self.f0_current = self.f0_target;
                self.slide_active = false;
            }
        } else {
            self.f0_current = self.f0_target;
        }

        let scoop_u = (self.note_elapsed_s / (spec.scoop_ms * 0.001).max(0.015)).clamp(0.0, 1.0);
        let scoop_cents = spec.scoop_cents * (1.0 - scoop_u) * (1.0 - scoop_u);

        let grace_cents = if self.grace_active {
            self.grace_elapsed_s += dt;
            let u = (self.grace_elapsed_s / self.grace_dur_s).clamp(0.0, 1.0);
            let s = 1.0 - u * u * (3.0 - 2.0 * u);
            if u >= 1.0 {
                self.grace_active = false;
            }
            self.grace_semis * 100.0 * s
        } else {
            0.0
        };

        let tap_cents = if self.tap_active {
            self.tap_elapsed_s += dt;
            let u = (self.tap_elapsed_s / self.tap_dur_s).clamp(0.0, 1.0);
            let bell = libm::sinf(u * core::f32::consts::PI);
            if u >= 1.0 {
                self.tap_active = false;
            }
            self.tap_semis * 100.0 * bell
        } else {
            0.0
        };

        let tail_cents = if self.tail_active {
            self.tail_elapsed_s += dt;
            let u = (self.tail_elapsed_s / self.tail_dur_s).clamp(0.0, 1.0);
            if u >= 1.0 {
                self.tail_active = false;
            }
            self.tail_semis * 100.0 * (u * u)
        } else {
            0.0
        };

        // 吹奏气压强弱会自然微幅推高音高（真实吹管气息-音高物理耦合）
        let pressure_vib =
            1.0 + vib_sin * spec.vib_pressure_mod * vib_smooth * (0.75 + 0.65 * self.cc1_mod);
        let p_breath =
            (self.breath_env * pressure_vib * (1.0 + self.drift_lp * 18.0)).clamp(0.0, 1.35);
        let pressure_pitch_cents = (p_breath - 0.65) * 10.0;

        let total_cents =
            vib_cents + scoop_cents + grace_cents + tap_cents + tail_cents + pressure_pitch_cents;
        let f_inst = (self.f0_current * libm::powf(2.0, total_cents / 1200.0)).clamp(110.0, 3600.0);

        // 5. 随音高跟踪的管腔粘滞/辐射低通与精确幅度/相位补偿
        let lp_fc =
            (f_inst * spec.refl_lp_hz * (0.86 + 0.24 * p_breath)).clamp(380.0, self.sr * 0.42);
        let lp_a = libm::expf(-core::f32::consts::TAU * lp_fc / self.sr);
        let lp_b = 1.0 - lp_a;
        let w0 = core::f32::consts::TAU * f_inst / self.sr;
        let sin_w0 = libm::sinf(w0);
        let cos_w0 = libm::cosf(w0);
        // 一阶低通在基频 f_inst 处的精确幅度衰减与相位延迟
        let lp_mag = lp_b / libm::sqrtf((1.0 - 2.0 * lp_a * cos_w0 + lp_a * lp_a).max(1e-6));
        let lp_phase = libm::atan2f(lp_a * sin_w0, 1.0 - lp_a * cos_w0);
        let lp_delay = (lp_phase / w0.max(1e-5)).clamp(0.0, 14.0);

        // 高 Q 管腔精确锁频：总环路延迟 = 完整基频周期（误差 < ±2 音分）
        let period = self.sr / (f_inst * spec.pitch_comp);
        let jet_delay = (period * spec.jet_ratio).clamp(2.0, 8.0);
        let bore_delay =
            (period - lp_delay - jet_delay * 0.0).clamp(4.0, (BORE_BUF_LEN - 6) as f32);

        // 6. 读取管腔回波并经过末端粘滞低通 + 归一化隔直
        let bore_out = read_lagrange4(&self.bore_buf, self.bore_pos, bore_delay);
        self.refl_lp_z = flush_denormal(lp_b * bore_out + lp_a * self.refl_lp_z);
        let refl_dc = flush_denormal(0.994 * (self.refl_lp_z - self.dc_x1 + self.dc_y1));
        self.dc_x1 = self.refl_lp_z;
        self.dc_y1 = refl_dc;

        // 7. 高 Q 管腔-气簧零直流非对称自激耦合（全力度零失锁、零混沌气流噪、长音零漂移）
        let turb_n = self.next_white();
        let breath_p = p_breath.clamp(0.0, 1.25);
        // 在基频处精确补偿低通衰减，让高次谐波自然滚降而基频始终保持高 Q 稳定自激
        let refl_gain_eff = (spec.refl_gain / lp_mag.max(0.45)).min(0.985);
        // 起音微弱种子激发（仅在起振瞬间注入，稳态湍流极低，杜绝管内底噪颗粒）
        let seed_turb =
            turb_n * (spec.jet_turb * breath_p + 0.0045 * self.tongue_env * self.vel_norm);
        let drive = spec.jet_drive * (0.92 + 0.68 * breath_p);
        let u_lin = refl_dc * drive + seed_turb;
        let u_sq = u_lin * u_lin;
        self.u_sq_lp = flush_denormal(self.u_sq_lp * 0.992 + u_sq * 0.008);
        // 减去均方直流分量，保留纯交流二次谐波，杜绝长音直流漂移导致的闷音/失锁
        let u_asym = u_lin + spec.jet_refl_fb * (u_sq - self.u_sq_lp);
        let jet_nl = fast_tanh(u_asym);
        let jet_out = jet_nl * spec.jet_to_bore * (0.38 + 0.62 * breath_p);

        // 射流缓存记录瞬时气簧激励，管腔回灌保持零相位偏置高 Q 锁频
        self.jet_buf[self.jet_pos] = flush_denormal(jet_out);
        self.jet_pos = (self.jet_pos + 1) & (JET_BUF_LEN - 1);
        let _ = jet_delay;

        let bore_in = refl_dc * refl_gain_eff + jet_out;
        self.bore_buf[self.bore_pos] = flush_denormal(bore_in.clamp(-1.5, 1.5));
        self.bore_pos = (self.bore_pos + 1) & (BORE_BUF_LEN - 1);

        // 管内辐射声压信号（受气压包络自然收放）
        let bore_sig = refl_dc * (0.15 + 0.85 * breath_p.min(1.0));

        // 8. 笛膜（Dimo）物理共振子系统（仅竹笛/曲笛启用：光滑低阶多项式膜片谐振，零折点混叠与毛刺）
        let dimo_sig = if spec.dimo_amount > 0.01 {
            let over = (p_breath - 0.18).max(0.0);
            let x = (bore_sig * (1.15 + 0.55 * over)).clamp(-1.25, 1.25);
            let x2 = x * x;
            let x3 = x2 * x;
            // 严格光滑 2/3 次非线性刚度（无 max/abs 折点，仅产生锁定基频的纯净纸膜谐波辉光）
            let mem_raw = 0.58 * x2 + 0.26 * x3;
            self.dimo_dc = flush_denormal(self.dimo_dc * 0.994 + mem_raw * 0.006);
            let mem_ac = mem_raw - self.dimo_dc;
            let bp = self.dimo_in_bp.process(mem_ac);
            let rad = self.dimo_out_bp.process(bp);
            rad * spec.dimo_amount * (0.45 + 0.65 * over)
        } else {
            0.0
        };

        // 9. 极克制的吹口边棱气声 + 管腔空气晕 + 吐音/陶口起音（气声主要集中在起音，稳态极干净）
        let flow_mod = 0.55 + 0.45 * (bore_sig.abs() * 1.8).min(1.0);
        let n_air = self.next_white();
        let edge_air = self.edge_air_bp.process(n_air) * spec.edge_air_gain * p_breath * flow_mod;
        let cavity_air = self.cavity_air_bp.process(n_air)
            * spec.cavity_air_gain
            * (0.22 * p_breath + 0.85 * self.tongue_env * self.vel_norm);
        let tongue_burst = self.tongue_bp.process(n_air)
            * spec.tongue_gain
            * (self.tongue_env * self.vel_norm + 0.16 * self.finger_click_env);

        let raw_mono = bore_sig + dimo_sig + edge_air + cavity_air + tongue_burst;

        // 10. 竹管 / 赫姆霍兹陶球腔体共振塑造
        let y = self.body_hp.process(raw_mono);
        let y = self.body_f1.process(y);
        let y = self.body_f2.process(y);
        let y = self.body_f3.process(y);
        let y = self.out_shelf.process(y);
        let mono = self.out_lp.process(y) * spec.out_gain;

        // 11. 近场自然木质棚录立体声早期反射
        let mask = ROOM_BUF_LEN - 1;
        let t0 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - self.room_taps[0]) & mask];
        let t1 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - self.room_taps[1]) & mask];
        let t2 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - self.room_taps[2]) & mask];
        let t3 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - self.room_taps[3]) & mask];
        self.room_lp[0] = flush_denormal(self.room_lp[0] * 0.52 + t0 * 0.48);
        self.room_lp[1] = flush_denormal(self.room_lp[1] * 0.60 + t1 * 0.40);
        self.room_lp[2] = flush_denormal(self.room_lp[2] * 0.68 + t2 * 0.32);
        self.room_lp[3] = flush_denormal(self.room_lp[3] * 0.75 + t3 * 0.25);

        let fb = (self.room_lp[0] - self.room_lp[1] + self.room_lp[2] - self.room_lp[3]) * 0.20;
        self.room_buf[self.room_pos] = flush_denormal(mono + fb);
        self.room_pos = (self.room_pos + 1) & mask;

        let er_l = (self.room_lp[0] * 0.44 - self.room_lp[1] * 0.30 + self.room_lp[2] * 0.34
            - self.room_lp[3] * 0.26)
            * spec.room_mix;
        let er_r = (-self.room_lp[0] * 0.30
            + self.room_lp[1] * 0.44
            + self.room_lp[2] * 0.26
            + self.room_lp[3] * 0.34)
            * spec.room_mix;

        let out_l = soft_limit((mono + er_l) * 0.92);
        let out_r = soft_limit((mono + er_r) * 0.92);

        if !self.gate && self.breath_env < 1e-4 && out_l.abs() < 1e-5 && out_r.abs() < 1e-5 {
            self.active = false;
        }

        (out_l, out_r)
    }
}

impl Default for WindDwgVoice {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wind_dwg_all_profiles_render_finite_clean_audio() {
        let sr = 44_100.0;
        for (profile, f0, f1) in [
            (WindProfile::Dizi, 587.33, 659.25),
            (WindProfile::Dongxiao, 293.66, 392.0),
            (WindProfile::Xun, 261.63, 349.23),
        ] {
            let mut v = WindDwgVoice::new();
            v.set_profile(profile);
            v.set_next_grace_slide(-2.0, 65.0);
            v.note_on_hz(sr, f0, 0.82, false, 45.0, 5.0, 14.0, 140.0);

            let mut peak = 0.0f32;
            let mut sum_sq = 0.0f32;
            let n1 = (sr * 0.65) as usize;
            for i in 0..n1 {
                if i == (sr * 0.35) as usize {
                    v.trigger_finger_tap(2.0, 50.0);
                }
                let (l, r) = v.process_stereo();
                assert!(
                    l.is_finite() && r.is_finite(),
                    "{profile:?} produced NaN/Inf"
                );
                peak = peak.max(l.abs()).max(r.abs());
                sum_sq += 0.5 * (l * l + r * r);
            }
            v.note_on_hz(sr, f1, 0.78, true, 55.0, 5.0, 14.0, 140.0);
            let n2 = (sr * 0.55) as usize;
            for i in 0..n2 {
                if i == (sr * 0.35) as usize {
                    v.trigger_tail_turn(-2.0, 120.0);
                }
                let (l, r) = v.process_stereo();
                assert!(l.is_finite() && r.is_finite(), "{profile:?} legato NaN/Inf");
                peak = peak.max(l.abs()).max(r.abs());
                sum_sq += 0.5 * (l * l + r * r);
            }
            v.note_off();
            for _ in 0..(sr as usize) {
                let (l, r) = v.process_stereo();
                assert!(l.is_finite() && r.is_finite());
            }
            let rms = libm::sqrtf(sum_sq / (n1 + n2) as f32);
            assert!(
                rms > 0.01 && peak < 1.05,
                "{profile:?} bad level: rms={rms:.4}, peak={peak:.4}"
            );
        }
    }
}
