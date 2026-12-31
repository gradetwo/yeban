//! 零堆分配中国民乐簧管物理建模引擎（葫芦丝、巴乌、芦笙、唢呐）。
//!
//! 架构基于真实簧片-管腔耦合声学物理，并对标真实民乐独奏录音（CTIS）标定频谱与包络：
//! - **带限无混叠物理簧片激励**：按气息压强平滑调制簧片开合非对称度与谐波密度，
//!   彻底消除高次混叠毛刺与持续底噪；起音含极短、自然的舌吐/簧片启振瞬态。
//! - **居中 4 点 3 阶 Lagrange 分数延迟管腔波导**：
//!   - [`ReedProfile::Bawu`]（巴乌）：闭管柱形竹腔（半周期反相反射 `-refl`），物理抑制偶次谐波
//!     （实测 H2/H4 较 H1/H3 低 19–30 dB），呈现温润醇厚、带空腔木质单簧管感的云南竹管音色；
//!   - [`ReedProfile::Hulusi`]（葫芦丝）：云南自由铜簧 + 葫芦共鸣腔，奇偶谐波均衡、
//!     1.4–2.2 kHz 甜美柔歌唱共振峰、平滑柔和收顶，音色丝滑纯净；
//!   - [`ReedProfile::Lusheng`]（芦笙）：苗族铜质自由簧管，起音干脆利落，1.0–1.8 kHz
//!     H3/H4 金属簧片清亮辉光突出，收音干净利落；
//!   - [`ReedProfile::Suona`]（唢呐）：圆锥形木管 + 铜碗喇叭口双簧，圆锥号角自然衰减低频基音，
//!     950–2500 Hz 形成高穿透力的鼻腔/铜亮歌唱共振峰群，带鲜明音头滑入（哭腔）与宽幅气息颤音。
//! - **全套民乐演奏法与透明限幅**：支持无缝连奏滑音、倚音、打音、句尾回滑、气息表现力（CC11）、
//!   颤音缩放（CC1），以及 $|x| \le 0.72$ 严格线性无互调失真的透明软限幅器。

#![forbid(unsafe_code)]

use crate::math::flush_denormal;

/// 管腔波导环形缓冲区长度（2 的幂，48 kHz 下支持低至 ~25 Hz）。
const BORE_BUF_LEN: usize = 2048;
/// 近场棚录早期反射环形缓冲区长度（2 的幂）。
const ROOM_BUF_LEN: usize = 4096;

/// 簧管乐器物理配置档案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReedProfile {
    /// 葫芦丝（云南自由簧 + 葫芦腔甜美柔润音色）。
    Hulusi,
    /// 巴乌（横吹闭管竹腔自由簧，奇次谐波主导，温润木质单簧管感）。
    Bawu,
    /// 芦笙（苗族铜质自由簧，干脆起音 + 明亮金属簧片辉光）。
    Lusheng,
    /// 高音唢呐（高音圆锥双簧 + 铜碗喇叭口，高穿透鼻腔/铜亮共振峰，灵巧炽热）。
    Suona,
    /// 传统唢呐（中大号传统木管双簧 + 铜碗，中低频醇厚饱满，苍凉歌唱感与深沉气震音）。
    SuonaTraditional,
}

/// 轻量二阶双二滤波器（零堆分配，纯 `libm`）。
#[derive(Debug, Clone, Copy)]
struct ReedBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl ReedBiquad {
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
        let fc = hz.clamp(40.0, sr * 0.45);
        let qv = q.clamp(0.35, 10.0);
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
        let qv = q.clamp(0.35, 8.0);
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
        let fc = hz.clamp(50.0, sr * 0.45);
        let qv = q.clamp(0.35, 14.0);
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
        let fc = hz.clamp(40.0, sr * 0.45);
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

/// 快速无分支双曲正切近似（Padé 近似）。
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

/// 居中区间 4 点 3 阶 Lagrange 分数延迟插值。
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

/// 簧管乐器静态声学参数档案。
#[derive(Debug, Clone, Copy)]
struct ReedSpec {
    /// 是否闭管柱形腔（`true` = 半周期反相反射，天然奇次谐波主导，如巴乌）。
    closed_cylindrical: bool,
    /// 波导管腔反射系数（0.0..0.85）。
    bore_refl: f32,
    /// 波导管腔低通阻尼系数（截止频率相对于 `f0` 的倍率）。
    bore_lp_mult: f32,
    /// 基波与各次谐波权重 `[H1..H12]`（带限物理簧片气流展开系数）。
    harm_weights: [f32; 12],
    /// 气息压强对高次谐波（H3..H8）的动态亮度驱动权重。
    pressure_bright: f32,
    /// 簧片平滑饱和驱动系数。
    reed_drive: f32,
    /// 起音时间（ms）。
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
    /// 气震音对气息幅度的联动调制深度。
    vib_amp_mod: f32,
    /// 起音舌吐/簧片启振短瞬态增益。
    tongue_gain: f32,
    /// 起音瞬态衰减时间（ms）。
    tongue_ms: f32,
    /// 起音瞬态带通中心频率（Hz）。
    tongue_hz: f32,
    /// 起音瞬态带通 Q 值。
    tongue_q: f32,
    /// 是否双簧圆锥号角（启用物理非对称双簧脉冲、管壁反共振与有机微扰动）。
    is_suona: bool,
    /// 管腔/号角高通截止（Hz）。
    body_hp_hz: f32,
    /// 管壁/音孔第一反共振谷 (Hz, Q, dB；gain=0 表示直通)。
    body_notch: (f32, f32, f32),
    /// 铜碗/号角第二反共振谷 (Hz, Q, dB；gain=0 表示直通，用于消除塑料平直感)。
    body_notch2: (f32, f32, f32),
    /// 周期同步哨片气噪增益（极微弱，仅赋予真实芦苇哨片颗粒感）。
    reed_air_gain: f32,
    /// 周期同步哨片气噪带通中心频率（Hz）。
    reed_air_hz: f32,
    /// 共振峰 1 (Hz, Q, dB)。
    body_f1: (f32, f32, f32),
    /// 共振峰 2 (Hz, Q, dB)。
    body_f2: (f32, f32, f32),
    /// 共振峰 3 (Hz, Q, dB)。
    body_f3: (f32, f32, f32),
    /// 高频柔化搁架 (Hz, dB)。
    out_shelf: (f32, f32),
    /// 输出低通截止（Hz，消除数字刺耳毛刺）。
    out_lp_hz: f32,
    /// 棚录早期反射湿度。
    room_mix: f32,
    /// 最终输出标定增益。
    out_gain: f32,
}

impl ReedProfile {
    const fn spec(self) -> ReedSpec {
        match self {
            Self::Hulusi => ReedSpec {
                // 葫芦丝：云南自由铜簧 + 葫芦共鸣腔
                // 对标 CTIS 真实葫芦丝录音：H1-H3 均衡饱满，1.4-2.2kHz 甜美歌唱峰，>3.5kHz 极干净
                closed_cylindrical: false,
                bore_refl: 0.42,
                bore_lp_mult: 4.2,
                harm_weights: [
                    0.86, 0.94, 0.88, 0.44, 0.20, 0.09, 0.035, 0.015, 0.0, 0.0, 0.0, 0.0,
                ],
                pressure_bright: 0.34,
                reed_drive: 1.12,
                attack_ms: 26.0,
                release_ms: 115.0,
                scoop_cents: -16.0,
                scoop_ms: 52.0,
                vib_rate_hz: 5.1,
                vib_depth_cents: 16.0,
                vib_delay_ms: 145.0,
                vib_amp_mod: 0.10,
                tongue_gain: 0.010,
                tongue_ms: 14.0,
                tongue_hz: 1650.0,
                tongue_q: 2.0,
                is_suona: false,
                body_hp_hz: 175.0,
                body_notch: (1000.0, 1.5, 0.0),
                body_notch2: (2600.0, 2.0, 0.0),
                reed_air_gain: 0.0,
                reed_air_hz: 2200.0,
                body_f1: (560.0, 1.5, 1.5),
                body_f2: (1420.0, 1.7, 5.4),
                body_f3: (2130.0, 1.8, 4.8),
                out_shelf: (3300.0, -9.0),
                out_lp_hz: 4400.0,
                room_mix: 0.24,
                out_gain: 0.24,
            },
            Self::Bawu => ReedSpec {
                // 巴乌：横吹闭管柱形竹腔自由簧
                // 对标 CTIS 真实 F 调巴乌录音：H1/H3/H5 主导，偶次谐波 H2/H4 抑制 -20~-30dB，质心 ~1000Hz
                closed_cylindrical: true,
                bore_refl: 0.50,
                bore_lp_mult: 4.0,
                harm_weights: [
                    0.88, 0.07, 1.00, 0.03, 0.64, 0.02, 0.24, 0.01, 0.0, 0.0, 0.0, 0.0,
                ],
                pressure_bright: 0.26,
                reed_drive: 1.18,
                attack_ms: 22.0,
                release_ms: 110.0,
                scoop_cents: -14.0,
                scoop_ms: 48.0,
                vib_rate_hz: 4.9,
                vib_depth_cents: 14.0,
                vib_delay_ms: 155.0,
                vib_amp_mod: 0.09,
                tongue_gain: 0.011,
                tongue_ms: 12.0,
                tongue_hz: 1180.0,
                tongue_q: 1.9,
                is_suona: false,
                body_hp_hz: 135.0,
                body_notch: (1000.0, 1.5, 0.0),
                body_notch2: (2600.0, 2.0, 0.0),
                reed_air_gain: 0.0,
                reed_air_hz: 2200.0,
                body_f1: (380.0, 1.5, 2.0),
                body_f2: (1070.0, 1.6, 6.2),
                body_f3: (1780.0, 1.6, 3.4),
                out_shelf: (2700.0, -9.5),
                out_lp_hz: 3400.0,
                room_mix: 0.24,
                out_gain: 0.25,
            },
            Self::Lusheng => ReedSpec {
                // 芦笙：苗族铜质自由簧管
                // 对标 CTIS 真实芦笙录音：干脆利落起音，H3/H4 (1.05-1.75kHz) 铜簧清亮辉光突出，质心 ~1310Hz
                closed_cylindrical: false,
                bore_refl: 0.38,
                bore_lp_mult: 4.2,
                harm_weights: [
                    0.68, 0.74, 0.88, 0.96, 0.56, 0.28, 0.18, 0.10, 0.0, 0.0, 0.0, 0.0,
                ],
                pressure_bright: 0.42,
                reed_drive: 1.24,
                attack_ms: 11.0,
                release_ms: 82.0,
                scoop_cents: -6.0,
                scoop_ms: 22.0,
                vib_rate_hz: 5.4,
                vib_depth_cents: 11.0,
                vib_delay_ms: 140.0,
                vib_amp_mod: 0.08,
                tongue_gain: 0.018,
                tongue_ms: 9.0,
                tongue_hz: 1950.0,
                tongue_q: 2.1,
                is_suona: false,
                body_hp_hz: 175.0,
                body_notch: (1000.0, 1.5, 0.0),
                body_notch2: (2600.0, 2.0, 0.0),
                reed_air_gain: 0.0,
                reed_air_hz: 2200.0,
                body_f1: (680.0, 1.5, 1.8),
                body_f2: (1390.0, 1.9, 5.2),
                body_f3: (2380.0, 1.7, 2.8),
                out_shelf: (3700.0, -8.0),
                out_lp_hz: 4900.0,
                room_mix: 0.20,
                out_gain: 0.26,
            },
            Self::Suona => ReedSpec {
                // 高音唢呐：小号圆锥木管 + 铜碗双簧（V9 双簧-气柱伯努利耦合 + 口腔共鸣 + 演奏技巧联动）
                // 对标 CTIS 真实高音唢呐（gaoyin_1 / suona2_1）：
                // 1.0-2.0kHz 木管主体 ~24-32%，2.0-3.5kHz 敞亮铜碗主峰 ~56-62%，3.5-5.5kHz 金属泛音 ~6-15%，
                // 保留真实 9.5-11.5dB 峰值因数与腹式呼吸动态起伏。
                closed_cylindrical: false,
                bore_refl: 0.30,
                bore_lp_mult: 7.4,
                harm_weights: [
                    0.76, 1.00, 0.90, 0.62, 0.44, 0.30, 0.19, 0.12, 0.075, 0.045, 0.025, 0.014,
                ],
                pressure_bright: 0.64,
                reed_drive: 1.12,
                attack_ms: 11.0,
                release_ms: 155.0,
                scoop_cents: -26.0,
                scoop_ms: 36.0,
                vib_rate_hz: 5.1,
                vib_depth_cents: 26.0,
                vib_delay_ms: 135.0,
                vib_amp_mod: 0.32,
                tongue_gain: 0.088,
                tongue_ms: 11.0,
                tongue_hz: 2650.0,
                tongue_q: 1.4,
                is_suona: true,
                body_hp_hz: 510.0,
                body_notch: (1180.0, 2.5, -2.2),
                body_notch2: (4950.0, 2.0, -2.5),
                reed_air_gain: 0.125,
                reed_air_hz: 2850.0,
                body_f1: (1540.0, 1.35, 4.8),
                body_f2: (2660.0, 1.45, 7.8),
                body_f3: (3800.0, 1.85, 4.6),
                out_shelf: (5300.0, -6.5),
                out_lp_hz: 7600.0,
                room_mix: 0.32,
                out_gain: 0.36,
            },
            Self::SuonaTraditional => ReedSpec {
                // 传统唢呐（中大号传统木管双簧，V9 双簧-气柱伯努利耦合 + 口腔共鸣 + 哭腔嘴劲联动）
                // 对标 CTIS 真实传统唢呐（suona_std_1）：
                // 500-1000Hz 木管胸腔 ~9-13%，1.0-2.0kHz 醇厚人声歌唱核心 ~58-66%，
                // 2.0-3.5kHz 铜碗光彩 ~18-24%，深沉舒展非正弦腹式气颤与真实峰值动态。
                closed_cylindrical: false,
                bore_refl: 0.32,
                bore_lp_mult: 6.8,
                harm_weights: [
                    0.82, 1.00, 0.88, 0.58, 0.40, 0.27, 0.18, 0.11, 0.065, 0.038, 0.022, 0.012,
                ],
                pressure_bright: 0.60,
                reed_drive: 1.08,
                attack_ms: 14.0,
                release_ms: 180.0,
                scoop_cents: -36.0,
                scoop_ms: 48.0,
                vib_rate_hz: 4.8,
                vib_depth_cents: 36.0,
                vib_delay_ms: 125.0,
                vib_amp_mod: 0.38,
                tongue_gain: 0.082,
                tongue_ms: 13.0,
                tongue_hz: 2050.0,
                tongue_q: 1.4,
                is_suona: true,
                body_hp_hz: 310.0,
                body_notch: (1080.0, 2.4, -1.6),
                body_notch2: (3850.0, 2.2, -1.8),
                reed_air_gain: 0.115,
                reed_air_hz: 2350.0,
                body_f1: (790.0, 1.25, 2.6),
                body_f2: (1500.0, 1.40, 5.8),
                body_f3: (2800.0, 1.60, 6.8),
                out_shelf: (4800.0, -5.5),
                out_lp_hz: 6400.0,
                room_mix: 0.34,
                out_gain: 0.38,
            },
        }
    }
}

/// 零堆分配民乐簧管物理建模声部。
#[derive(Debug, Clone)]
pub struct ReedDwgVoice {
    sr: f32,
    profile: ReedProfile,
    active: bool,
    gate: bool,

    // 簧片相位与管腔波导状态
    phase: f32,
    bore_buf: [f32; BORE_BUF_LEN],
    bore_pos: usize,
    bore_lp_z: f32,
    dc_x1: f32,
    dc_y1: f32,

    // 音高、连奏滑音与演奏装饰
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
    turn_active: bool,
    turn_elapsed_s: f32,
    turn_dur_s: f32,
    turn_dip_semis: f32,

    // 气息与颤音包络
    breath_env: f32,
    tongue_env: f32,
    vib_phase: f32,
    vib_env: f32,
    vib_rate_hz: f32,
    vib_depth_cents: f32,
    vib_delay_s: f32,
    portamento_ms: f32,
    expression: f32,
    vibrato_scale: f32,
    portamento_scale: f32,
    flutter_depth: f32,
    flutter_rate_hz: f32,
    flutter_phase: f32,

    // 双簧微扰动与有机气息波动状态
    jitter_lp: f32,
    shimmer_lp: f32,
    reed_dc_x1: f32,
    reed_dc_y1: f32,
    horn_dc_x1: f32,
    horn_dc_y1: f32,
    oral_tilt_z: f32,
    reed_slap_env: f32,

    // 瞬态滤波与共鸣腔滤波器组
    rng: u32,
    tongue_bp: ReedBiquad,
    reed_air_bp: ReedBiquad,
    body_hp: ReedBiquad,
    body_notch: ReedBiquad,
    body_notch2: ReedBiquad,
    body_f1: ReedBiquad,
    body_f2: ReedBiquad,
    body_f3: ReedBiquad,
    out_shelf: ReedBiquad,
    out_lp: ReedBiquad,

    // 近场棚录立体声早期反射与全通扩散（唢呐铜碗空间投射）
    room_buf: [f32; ROOM_BUF_LEN],
    room_pos: usize,
    room_lp_l: f32,
    room_lp_r: f32,
    diff_buf_l: [f32; 256],
    diff_buf_r: [f32; 256],
    diff_pos: usize,
    tail_silent_samples: u32,
}

impl Default for ReedDwgVoice {
    fn default() -> Self {
        Self::new()
    }
}

impl ReedDwgVoice {
    /// 创建零堆分配簧管物理建模声部。
    #[must_use]
    pub fn new() -> Self {
        let mut v = Self {
            sr: 48_000.0,
            profile: ReedProfile::Hulusi,
            active: false,
            gate: false,
            phase: 0.0,
            bore_buf: [0.0; BORE_BUF_LEN],
            bore_pos: 0,
            bore_lp_z: 0.0,
            dc_x1: 0.0,
            dc_y1: 0.0,
            f0_target: 440.0,
            f0_current: 440.0,
            slide_start_hz: 440.0,
            slide_elapsed_s: 0.0,
            slide_dur_s: 0.0,
            slide_active: false,
            note_elapsed_s: 0.0,
            vel_norm: 0.8,
            pending_grace_semis: 0.0,
            pending_grace_ms: 0.0,
            grace_active: false,
            grace_elapsed_s: 0.0,
            grace_dur_s: 0.0,
            grace_semis: 0.0,
            tap_active: false,
            tap_elapsed_s: 0.0,
            tap_dur_s: 0.0,
            tap_semis: 0.0,
            turn_active: false,
            turn_elapsed_s: 0.0,
            turn_dur_s: 0.0,
            turn_dip_semis: 0.0,
            breath_env: 0.0,
            tongue_env: 0.0,
            vib_phase: 0.0,
            vib_env: 0.0,
            vib_rate_hz: 5.1,
            vib_depth_cents: 16.0,
            vib_delay_s: 0.145,
            portamento_ms: 48.0,
            expression: 1.0,
            vibrato_scale: 1.0,
            portamento_scale: 1.0,
            flutter_depth: 0.0,
            flutter_rate_hz: 27.0,
            flutter_phase: 0.0,
            jitter_lp: 0.0,
            shimmer_lp: 0.0,
            reed_dc_x1: 0.0,
            reed_dc_y1: 0.0,
            horn_dc_x1: 0.0,
            horn_dc_y1: 0.0,
            oral_tilt_z: 0.0,
            reed_slap_env: 0.0,
            rng: 0x3579_BDF1,
            tongue_bp: ReedBiquad::identity(),
            reed_air_bp: ReedBiquad::identity(),
            body_hp: ReedBiquad::identity(),
            body_notch: ReedBiquad::identity(),
            body_notch2: ReedBiquad::identity(),
            body_f1: ReedBiquad::identity(),
            body_f2: ReedBiquad::identity(),
            body_f3: ReedBiquad::identity(),
            out_shelf: ReedBiquad::identity(),
            out_lp: ReedBiquad::identity(),
            room_buf: [0.0; ROOM_BUF_LEN],
            room_pos: 0,
            room_lp_l: 0.0,
            room_lp_r: 0.0,
            diff_buf_l: [0.0; 256],
            diff_buf_r: [0.0; 256],
            diff_pos: 0,
            tail_silent_samples: 0,
        };
        v.configure_filters(48_000.0, ReedProfile::Hulusi);
        v
    }

    /// 切换簧管乐器档案。
    pub fn set_profile(&mut self, profile: ReedProfile) {
        if self.profile != profile {
            self.profile = profile;
            self.configure_filters(self.sr, profile);
        }
    }

    /// 返回当前声部是否处于发声或尾音衰减状态。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 重置波导与滤波器内部状态。
    pub fn reset(&mut self) {
        self.active = false;
        self.gate = false;
        self.phase = 0.0;
        self.bore_buf.fill(0.0);
        self.bore_pos = 0;
        self.bore_lp_z = 0.0;
        self.dc_x1 = 0.0;
        self.dc_y1 = 0.0;
        self.breath_env = 0.0;
        self.tongue_env = 0.0;
        self.vib_env = 0.0;
        self.flutter_phase = 0.0;
        self.slide_active = false;
        self.grace_active = false;
        self.tap_active = false;
        self.turn_active = false;
        self.jitter_lp = 0.0;
        self.shimmer_lp = 0.0;
        self.reed_dc_x1 = 0.0;
        self.reed_dc_y1 = 0.0;
        self.horn_dc_x1 = 0.0;
        self.horn_dc_y1 = 0.0;
        self.oral_tilt_z = 0.0;
        self.reed_slap_env = 0.0;
        self.tongue_bp.reset();
        self.reed_air_bp.reset();
        self.body_hp.reset();
        self.body_notch.reset();
        self.body_notch2.reset();
        self.body_f1.reset();
        self.body_f2.reset();
        self.body_f3.reset();
        self.out_shelf.reset();
        self.out_lp.reset();
        self.room_buf.fill(0.0);
        self.room_pos = 0;
        self.room_lp_l = 0.0;
        self.room_lp_r = 0.0;
        self.diff_buf_l.fill(0.0);
        self.diff_buf_r.fill(0.0);
        self.diff_pos = 0;
        self.tail_silent_samples = 0;
    }

    /// 预约下一音符的倚音滑入。
    pub fn set_next_grace_slide(&mut self, semis: f32, dur_ms: f32) {
        self.pending_grace_semis = semis.clamp(-12.0, 12.0);
        self.pending_grace_ms = dur_ms.clamp(12.0, 260.0);
    }

    /// 清除预约装饰音。
    pub fn clear_pending_ornament(&mut self) {
        self.pending_grace_semis = 0.0;
        self.pending_grace_ms = 0.0;
    }

    /// 在持续音中触发指孔打音（短促瞬时上扬音高）。
    pub fn trigger_finger_tap(&mut self, semis: f32, dur_ms: f32) {
        self.tap_active = true;
        self.tap_elapsed_s = 0.0;
        self.tap_semis = semis.clamp(-5.0, 5.0);
        self.tap_dur_s = dur_ms.clamp(16.0, 120.0) * 0.001;
    }

    /// 触发句尾回滑/回音装饰。
    pub fn trigger_tail_turn(&mut self, dip_semis: f32, dur_ms: f32) {
        self.turn_active = true;
        self.turn_elapsed_s = 0.0;
        self.turn_dip_semis = dip_semis.clamp(-5.0, 5.0);
        self.turn_dur_s = dur_ms.clamp(60.0, 380.0) * 0.001;
    }

    /// 实时设置气息表现力缩放（0.25..1.45）。
    pub fn set_expression(&mut self, scale: f32) {
        self.expression = scale.clamp(0.25, 1.45);
    }

    /// 实时设置颤音深度缩放（0.0..2.5）。
    pub fn set_vibrato_scale(&mut self, scale: f32) {
        self.vibrato_scale = scale.clamp(0.0, 2.5);
    }

    /// 实时设置滑音时长缩放（0.25..2.5）。
    pub fn set_portamento_scale(&mut self, scale: f32) {
        self.portamento_scale = scale.clamp(0.25, 2.5);
    }

    /// 实时设置花舌（颤舌）深度与速率（`depth` 0.0..1.0，`rate_hz` 18.0..38.0 Hz）。
    pub fn set_flutter_tongue(&mut self, depth: f32, rate_hz: f32) {
        self.flutter_depth = depth.clamp(0.0, 1.0);
        if rate_hz > 1.0 {
            self.flutter_rate_hz = rate_hz.clamp(18.0, 38.0);
        }
    }

    fn configure_filters(&mut self, sr: f32, profile: ReedProfile) {
        let sr = sr.max(8_000.0);
        let spec = profile.spec();
        self.tongue_bp
            .set_bandpass(sr, spec.tongue_hz, spec.tongue_q);
        self.reed_air_bp.set_bandpass(
            sr,
            spec.reed_air_hz,
            if spec.is_suona { 0.92 } else { 1.45 },
        );
        self.body_hp.set_highpass(sr, spec.body_hp_hz, 0.76);
        if spec.body_notch.2.abs() > 0.05 {
            self.body_notch.set_peaking(
                sr,
                spec.body_notch.0,
                spec.body_notch.1,
                spec.body_notch.2,
            );
        } else {
            self.body_notch = ReedBiquad::identity();
        }
        if spec.body_notch2.2.abs() > 0.05 {
            self.body_notch2.set_peaking(
                sr,
                spec.body_notch2.0,
                spec.body_notch2.1,
                spec.body_notch2.2,
            );
        } else {
            self.body_notch2 = ReedBiquad::identity();
        }
        self.body_f1
            .set_peaking(sr, spec.body_f1.0, spec.body_f1.1, spec.body_f1.2);
        self.body_f2
            .set_peaking(sr, spec.body_f2.0, spec.body_f2.1, spec.body_f2.2);
        self.body_f3
            .set_peaking(sr, spec.body_f3.0, spec.body_f3.1, spec.body_f3.2);
        self.out_shelf
            .set_high_shelf(sr, spec.out_shelf.0, spec.out_shelf.1);
        self.out_lp.set_lowpass(sr, spec.out_lp_hz, 0.72);
    }

    /// 以基频触发音符（支持断奏吐音与不断气连奏换指）。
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
        let sr = sample_rate.max(8_000.0);
        let sr_changed = (self.sr - sr).abs() > 1.0;
        self.sr = sr;
        if sr_changed {
            self.configure_filters(sr, self.profile);
        }

        let spec = self.profile.spec();
        let f0 = f0_hz.clamp(110.0, sr * 0.20);
        let was_active = self.active && self.breath_env > 0.04;
        self.vel_norm = vel_norm.clamp(0.08, 1.0);
        self.portamento_ms = portamento_ms.clamp(14.0, 260.0);
        self.vib_rate_hz = if vib_rate_hz > 0.5 {
            vib_rate_hz.clamp(2.5, 8.5)
        } else {
            spec.vib_rate_hz
        };
        self.vib_depth_cents = if vib_depth_cents > 0.5 {
            vib_depth_cents.clamp(2.0, 48.0)
        } else {
            spec.vib_depth_cents
        };
        self.vib_delay_s = if vib_delay_ms > 5.0 {
            vib_delay_ms.clamp(20.0, 600.0) * 0.001
        } else {
            spec.vib_delay_ms * 0.001
        };

        self.f0_target = f0;
        self.note_elapsed_s = 0.0;
        self.tap_active = false;
        self.turn_active = false;
        self.tail_silent_samples = 0;

        if self.pending_grace_semis.abs() > 0.05 {
            self.grace_active = true;
            self.grace_elapsed_s = 0.0;
            self.grace_semis = self.pending_grace_semis;
            self.grace_dur_s = self.pending_grace_ms * 0.001;
            self.pending_grace_semis = 0.0;
            self.pending_grace_ms = 0.0;
        } else {
            self.grace_active = false;
        }

        if legato && was_active {
            self.slide_start_hz = self.f0_current.max(110.0);
            self.slide_elapsed_s = 0.0;
            self.slide_dur_s =
                (self.portamento_ms * self.portamento_scale).clamp(16.0, 260.0) * 0.001;
            self.slide_active = true;
            self.tongue_env = self.tongue_env.max(0.18 * self.vel_norm);
            if spec.is_suona {
                // 循环换气连奏：保持气柱连贯与部分颤音惯性，仅叠加轻微换指气流波动
                self.vib_env *= 0.58;
                self.reed_slap_env = self.reed_slap_env.max(0.18 * self.vel_norm);
            }
        } else {
            self.f0_current = f0;
            self.slide_active = false;
            if spec.is_suona && was_active {
                // 唢呐吐音/双吐：舌尖瞬时阻气再爆破（breath_env 短促回落），保留残余圆锥气柱支撑
                for s in &mut self.bore_buf {
                    *s *= 0.38;
                }
                self.bore_lp_z *= 0.38;
                self.breath_env *= 0.62;
                self.vib_env *= 0.20;
                self.reed_slap_env = self.vel_norm;
            } else {
                self.bore_buf.fill(0.0);
                self.bore_lp_z = 0.0;
                self.dc_x1 = 0.0;
                self.dc_y1 = 0.0;
                self.phase = 0.0;
                self.vib_env = 0.0;
                self.vib_phase = 0.0;
                self.reed_slap_env = if spec.is_suona { self.vel_norm } else { 0.0 };
            }
            self.tongue_env = self.vel_norm;
        }

        self.gate = true;
        self.active = true;
    }

    /// 释放音符，气息平顺回落并保留管腔余韵。
    pub fn note_off(&mut self) {
        self.gate = false;
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        ((x >> 9) as f32 * (1.0 / 4_194_304.0)) - 1.0
    }

    /// 计算单样本立体声输出（零堆分配）。
    pub fn process_stereo(&mut self) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        let spec = self.profile.spec();
        let inv_sr = 1.0 / self.sr;
        self.note_elapsed_s += inv_sr;

        // 1. 气息压强包络
        let target_breath = if self.gate {
            (0.40 + 0.60 * self.vel_norm) * self.expression
        } else {
            0.0
        };
        let env_ms = if self.gate {
            spec.attack_ms
        } else {
            spec.release_ms
        };
        let env_coeff = 1.0 - libm::expf(-3.2 / (env_ms * 0.001 * self.sr).max(8.0));
        self.breath_env =
            flush_denormal(self.breath_env + (target_breath - self.breath_env) * env_coeff);

        // 起音舌吐/簧片启振短瞬态衰减（唢呐另带 ~22ms 哨片亚阈值启振混沌包络）
        let tongue_dec = libm::expf(-4.5 / (spec.tongue_ms * 0.001 * self.sr).max(4.0));
        self.tongue_env = flush_denormal(self.tongue_env * tongue_dec);
        if spec.is_suona && self.reed_slap_env > 1.0e-4 {
            let slap_dec = libm::expf(-4.0 / (0.022 * self.sr).max(8.0));
            self.reed_slap_env = flush_denormal(self.reed_slap_env * slap_dec);
        }

        // 2. 连奏 S 曲线滑音
        if self.slide_active {
            self.slide_elapsed_s += inv_sr;
            let u = (self.slide_elapsed_s / self.slide_dur_s.max(0.005)).clamp(0.0, 1.0);
            let s = u * u * (3.0 - 2.0 * u);
            let ratio = self.f0_target / self.slide_start_hz.max(110.0);
            self.f0_current = self.slide_start_hz * libm::powf(ratio, s);
            if u >= 1.0 {
                self.slide_active = false;
                self.f0_current = self.f0_target;
            }
        } else {
            self.f0_current = self.f0_target;
        }

        // 3. 音头压音/哭腔滑入 + 倚音 + 打音 + 句尾回滑 + 气息颤音
        let scoop_s = (spec.scoop_ms * 0.001).max(0.006);
        let scoop_cents = if !self.slide_active && self.note_elapsed_s < scoop_s * 3.0 {
            spec.scoop_cents * libm::expf(-self.note_elapsed_s / scoop_s)
        } else {
            0.0
        };

        let mut orn_semis = 0.0;
        if self.grace_active {
            self.grace_elapsed_s += inv_sr;
            let u = (self.grace_elapsed_s / self.grace_dur_s.max(0.01)).clamp(0.0, 1.0);
            orn_semis += self.grace_semis * (1.0 - u) * (1.0 - u);
            if u >= 1.0 {
                self.grace_active = false;
            }
        }
        if self.tap_active {
            self.tap_elapsed_s += inv_sr;
            let u = (self.tap_elapsed_s / self.tap_dur_s.max(0.01)).clamp(0.0, 1.0);
            orn_semis += self.tap_semis * libm::sinf(core::f32::consts::PI * u);
            if u >= 1.0 {
                self.tap_active = false;
            }
        }
        if self.turn_active {
            self.turn_elapsed_s += inv_sr;
            let u = (self.turn_elapsed_s / self.turn_dur_s.max(0.02)).clamp(0.0, 1.0);
            orn_semis += self.turn_dip_semis * libm::sinf(core::f32::consts::PI * u);
            if u >= 1.0 {
                self.turn_active = false;
            }
        }

        // 双簧有机微扰动（低通随机游走，仅用于唢呐，零周期机械感）
        let (jitter_cents, shimmer_mod, vib_rate_drift) = if spec.is_suona {
            let n1 = self.next_noise();
            let n2 = self.next_noise();
            let j_alpha = 1.0 - libm::expf(-core::f32::consts::TAU * 14.0 * inv_sr);
            let s_alpha = 1.0 - libm::expf(-core::f32::consts::TAU * 7.5 * inv_sr);
            self.jitter_lp = flush_denormal(self.jitter_lp + (n1 - self.jitter_lp) * j_alpha);
            self.shimmer_lp = flush_denormal(self.shimmer_lp + (n2 - self.shimmer_lp) * s_alpha);
            (
                self.jitter_lp * 18.0,
                1.0 + self.shimmer_lp * 0.22,
                1.0 + self.shimmer_lp * 0.35,
            )
        } else {
            (0.0, 1.0, 1.0)
        };

        // 颤音渐入
        let vib_target = if self.gate && self.note_elapsed_s >= self.vib_delay_s {
            1.0
        } else {
            0.0
        };
        let vib_ramp_s = if spec.is_suona { 0.22 } else { 0.14 };
        let vib_ramp = 1.0 - libm::expf(-1.0 / (vib_ramp_s * self.sr).max(16.0));
        self.vib_env = flush_denormal(self.vib_env + (vib_target - self.vib_env) * vib_ramp);
        self.vib_phase +=
            core::f32::consts::TAU * self.vib_rate_hz * vib_rate_drift.clamp(0.88, 1.12) * inv_sr;
        if self.vib_phase >= core::f32::consts::TAU {
            self.vib_phase -= core::f32::consts::TAU;
        }
        // 唢呐采用非正弦腹式气震音（宽厚波谷 + 饱满胸腔推送波峰），更具人声歌唱感
        let vib_lfo = if spec.is_suona {
            (libm::sinf(self.vib_phase) + 0.22 * libm::sinf(2.0 * self.vib_phase - 0.55)
                - 0.07 * libm::cosf(3.0 * self.vib_phase))
                * 0.86
        } else {
            libm::sinf(self.vib_phase)
        };
        let vib_cents = vib_lfo * self.vib_depth_cents * self.vib_env * self.vibrato_scale;

        // 花舌（颤舌）气息与微音高调制（唢呐使用非对称阻气脉冲+速率微抖动+喉部气流湍流）
        let (flutter_amp, flutter_cents, flutter_bright, flutter_turb) =
            if self.flutter_depth > 0.001 {
                let fl_jitter = if spec.is_suona {
                    (1.0 + self.jitter_lp * 0.58).clamp(0.82, 1.18)
                } else {
                    1.0
                };
                self.flutter_phase +=
                    core::f32::consts::TAU * self.flutter_rate_hz * fl_jitter * inv_sr;
                if self.flutter_phase >= core::f32::consts::TAU {
                    self.flutter_phase -= core::f32::consts::TAU;
                }
                let raw_fl = 0.5 + 0.5 * libm::sinf(self.flutter_phase);
                if spec.is_suona {
                    let dip = raw_fl * raw_fl;
                    (
                        1.0 - 0.56 * self.flutter_depth * dip,
                        -11.0 * self.flutter_depth * dip,
                        1.0 - 0.30 * self.flutter_depth * dip,
                        self.flutter_depth * dip,
                    )
                } else {
                    (
                        1.0 - 0.36 * self.flutter_depth * raw_fl,
                        14.0 * self.flutter_depth * (raw_fl - 0.5),
                        1.0,
                        0.0,
                    )
                }
            } else {
                (1.0, 0.0, 1.0, 0.0)
            };

        // 唢呐哨片亚阈值启振音高咬合 + 句尾收气自然轻微压低
        let onset_sag_cents = if spec.is_suona && self.reed_slap_env > 1.0e-3 {
            -16.0 * self.reed_slap_env * (0.55 + 0.45 * self.jitter_lp)
        } else {
            0.0
        };
        let release_sag_cents = if spec.is_suona && !self.gate && self.breath_env < 0.45 {
            -13.0 * (1.0 - (self.breath_env / 0.45).clamp(0.0, 1.0))
        } else {
            0.0
        };

        let bend_cents = scoop_cents + orn_semis * 100.0 + vib_cents;
        let total_cents =
            bend_cents + flutter_cents + jitter_cents + onset_sag_cents + release_sag_cents;
        let f_inst =
            (self.f0_current * libm::powf(2.0, total_cents / 1200.0)).clamp(90.0, self.sr * 0.22);

        // 气息幅度与颤音、花舌同步呼吸（唢呐带自然腹式底气推送，长音越吹越饱满不气短）
        let atk_bite = if spec.is_suona && self.gate {
            let onset_push = 0.10 * libm::expf(-self.note_elapsed_s / 0.024);
            let diaphragm_swell = 0.86 + 0.26 * (1.0 - libm::expf(-self.note_elapsed_s / 0.26));
            diaphragm_swell + onset_push
        } else {
            1.0
        };
        let p_breath = (self.breath_env
            * atk_bite
            * shimmer_mod.clamp(0.84, 1.16)
            * (1.0 + spec.vib_amp_mod * vib_lfo * self.vib_env)
            * flutter_amp)
            .max(0.0);

        // 4. 带限物理簧片气流激励
        self.phase += core::f32::consts::TAU * f_inst * inv_sr;
        if self.phase >= core::f32::consts::TAU {
            self.phase -= core::f32::consts::TAU;
        }

        let nyq_guard = self.sr * 0.42;
        let driven = if spec.is_suona {
            // 双簧片-圆锥气柱非线性伯努利压力反馈耦合（Δp = p_mouth - k * p_bore）
            let bore_ret = self.bore_lp_z.clamp(-1.2, 1.2);
            let delta_p = (p_breath - 0.26 * bore_ret).clamp(0.0, 1.85);
            let slit_open = (1.0 - 0.20 * (delta_p - 0.65).max(0.0)).clamp(0.58, 1.08);
            let bernoulli_mod = (slit_open * libm::sqrtf(delta_p + 0.04)).clamp(0.25, 1.38);
            let phase_couple = 0.13 * bore_ret;

            // 音区耦合（低音区木管浑厚，高音超吹区铜碗聚焦）+ 哭腔/嘴劲-音色联动
            let reg_bright = libm::powf((f_inst / 580.0).clamp(0.65, 1.85), 0.26);
            let bend_bright = (1.0 + bend_cents / 190.0).clamp(0.76, 1.24);
            let atk_bloom = 0.62 + 0.38 * (1.0 - libm::expf(-self.note_elapsed_s / 0.020));
            let vib_bright = 1.0 + 0.18 * vib_lfo * self.vib_env * self.vibrato_scale;
            let bright_mod = (0.64
                + spec.pressure_bright
                    * p_breath
                    * atk_bloom
                    * flutter_bright
                    * vib_bright
                    * reg_bright
                    * bend_bright)
                .clamp(0.42, 1.64);
            let mut reed_pulse = 0.0_f32;
            let mut h = 1_usize;
            while h <= 14 {
                let hf = f_inst * (h as f32);
                if hf >= nyq_guard {
                    break;
                }
                let base_w = if h <= 12 {
                    spec.harm_weights[h - 1]
                } else {
                    spec.harm_weights[11] * libm::powf(0.65, (h - 12) as f32)
                };
                if base_w > 0.0001 {
                    let nyq_fade = ((nyq_guard - hf) / (0.14 * nyq_guard)).clamp(0.0, 1.0);
                    let dyn_w = if h >= 3 {
                        base_w * libm::powf(bright_mod, (h - 2) as f32 * 0.28)
                    } else {
                        base_w
                    };
                    // 余弦对齐形成双簧片开启尖峰与闭合平底，叠加圆锥管反馈相位牵引
                    let ph = (self.phase + phase_couple) * (h as f32) + 0.08 * (h as f32);
                    reed_pulse += dyn_w * nyq_fade * libm::cosf(ph);
                }
                h += 1;
            }
            // 温和单调非对称哨片闭合非线性 + 伯努利缝隙流耦合（保留宽动态峰值因数）
            let x = reed_pulse * 0.25 * spec.reed_drive * (0.48 + 0.52 * bernoulli_mod);
            let asym = x - 0.14 * x * fast_tanh(x * 0.80);
            let sat = fast_tanh(asym * 0.88);
            // 去除非对称二次项引入的直流分量
            let ac = sat - self.reed_dc_x1 + 0.995 * self.reed_dc_y1;
            self.reed_dc_x1 = sat;
            self.reed_dc_y1 = flush_denormal(ac);
            ac
        } else {
            let bright_mod = (0.65 + spec.pressure_bright * p_breath).clamp(0.45, 1.45);
            let mut reed_flow = 0.0_f32;
            let mut h = 1_usize;
            while h <= 12 {
                let hf = f_inst * (h as f32);
                if hf >= nyq_guard {
                    break;
                }
                let w = spec.harm_weights[h - 1];
                if w > 0.0001 {
                    let nyq_fade = ((nyq_guard - hf) / (0.12 * nyq_guard)).clamp(0.0, 1.0);
                    let dyn_w = if h >= 3 {
                        w * libm::powf(bright_mod, (h - 2) as f32 * 0.45)
                    } else {
                        w
                    };
                    let ph = self.phase * (h as f32) + if h.is_multiple_of(2) { 0.25 } else { 0.0 };
                    reed_flow += dyn_w * nyq_fade * libm::sinf(ph);
                }
                h += 1;
            }
            fast_tanh(reed_flow * spec.reed_drive * (0.55 + 0.45 * p_breath))
        };

        // 5. 管腔波导耦合（巴乌闭管半周期反相反射 vs 葫芦丝/芦笙/唢呐全周期同相反射）
        let bore_delay = if spec.closed_cylindrical {
            (self.sr / (2.0 * f_inst) - 0.5).clamp(4.0, (BORE_BUF_LEN - 6) as f32)
        } else {
            (self.sr / f_inst - 0.5).clamp(4.0, (BORE_BUF_LEN - 6) as f32)
        };
        let delayed = read_lagrange4(&self.bore_buf, self.bore_pos, bore_delay);
        let lp_hz = (f_inst * spec.bore_lp_mult).clamp(500.0, self.sr * 0.42);
        let lp_alpha = 1.0 - libm::expf(-core::f32::consts::TAU * lp_hz * inv_sr);
        self.bore_lp_z = flush_denormal(self.bore_lp_z + (delayed - self.bore_lp_z) * lp_alpha);
        let refl_sign = if spec.closed_cylindrical { -1.0 } else { 1.0 };
        let bore_fb = refl_sign * spec.bore_refl * self.bore_lp_z;

        let bore_in = flush_denormal(driven * p_breath * (1.0 - spec.bore_refl * 0.65) + bore_fb);
        self.bore_buf[self.bore_pos] = bore_in;
        self.bore_pos = (self.bore_pos + 1) & (BORE_BUF_LEN - 1);

        // 去除微弱直流偏置
        let dc_out = bore_in - self.dc_x1 + 0.996 * self.dc_y1;
        self.dc_x1 = bore_in;
        self.dc_y1 = flush_denormal(dc_out);

        // 6. 极短自然起音舌吐瞬态 + 唢呐周期同步微弱哨片气颗粒
        let tongue = if self.tongue_env > 1.0e-4 {
            let n = self.next_noise();
            self.tongue_bp.process(n) * self.tongue_env * spec.tongue_gain
        } else {
            0.0
        };
        let reed_air = if spec.reed_air_gain > 0.0 && p_breath > 0.02 {
            let open_gate = 0.5 + 0.5 * libm::cosf(self.phase);
            let n = self.next_noise();
            let air_mod = 0.40 + 0.60 * open_gate * open_gate;
            let onset_turb = 1.0 + 1.65 * self.reed_slap_env + 1.45 * flutter_turb;
            self.reed_air_bp.process(n) * spec.reed_air_gain * p_breath * air_mod * onset_turb
        } else {
            0.0
        };

        // 7. 管腔/葫芦/铜碗共鸣峰与柔化输出链
        let mut sig = dc_out + tongue + reed_air;
        sig = self.body_hp.process(sig);
        sig = self.body_notch.process(sig);
        sig = self.body_f1.process(sig);
        sig = self.body_notch2.process(sig);
        sig = self.body_f2.process(sig);
        sig = self.body_f3.process(sig);
        if spec.is_suona {
            // 口腔/喉腔动态共鸣倾斜：气息推送或上滑提亮铜碗明度，压音哭腔/弱吹柔和木管化
            let tilt_alpha = 1.0 - libm::expf(-core::f32::consts::TAU * 1850.0 * inv_sr);
            self.oral_tilt_z =
                flush_denormal(self.oral_tilt_z + (sig - self.oral_tilt_z) * tilt_alpha);
            let oral_hi = sig - self.oral_tilt_z;
            let oral_gain =
                (0.84 + 0.28 * p_breath.clamp(0.0, 1.35) + (bend_cents / 260.0).clamp(-0.18, 0.20))
                    .clamp(0.68, 1.32);
            sig = self.oral_tilt_z + oral_hi * oral_gain;

            // 铜碗号角温润声压凝聚（更宽松的非线性膝点，保留真实 9.5-11.5dB 峰值动态）
            let horn_drive = 0.56 + 0.24 * p_breath.clamp(0.0, 1.35);
            let u = sig * horn_drive;
            let brass_u = u + 0.055 * u * fast_tanh(u * 0.75);
            let sat_horn = fast_tanh(brass_u) * 1.46;
            let ac_horn = sat_horn - self.horn_dc_x1 + 0.996 * self.horn_dc_y1;
            self.horn_dc_x1 = sat_horn;
            self.horn_dc_y1 = flush_denormal(ac_horn);
            sig = ac_horn;
        }
        sig = self.out_shelf.process(sig);
        sig = self.out_lp.process(sig);
        let dry = sig * spec.out_gain;

        // 8. 棚录自然早期反射立体声像（唢呐叠加中长反馈全通扩散，营造开阔铜碗厅堂尾韵）
        let room_fb = if spec.is_suona {
            0.52 * (self.room_lp_l + self.room_lp_r) * 0.5
        } else {
            0.0
        };
        self.room_buf[self.room_pos] = flush_denormal(dry + room_fb);
        let tap_l1 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - 331) & (ROOM_BUF_LEN - 1)];
        let tap_l2 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - 863) & (ROOM_BUF_LEN - 1)];
        let tap_r1 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - 439) & (ROOM_BUF_LEN - 1)];
        let tap_r2 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - 1031) & (ROOM_BUF_LEN - 1)];
        self.room_pos = (self.room_pos + 1) & (ROOM_BUF_LEN - 1);

        let (wet_l, wet_r) = if spec.is_suona {
            let tap_l3 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - 1871) & (ROOM_BUF_LEN - 1)];
            let tap_l4 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - 3313) & (ROOM_BUF_LEN - 1)];
            let tap_r3 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - 2143) & (ROOM_BUF_LEN - 1)];
            let tap_r4 = self.room_buf[(self.room_pos + ROOM_BUF_LEN - 3677) & (ROOM_BUF_LEN - 1)];
            let in_l = 0.30 * tap_l1 + 0.26 * tap_l2 + 0.24 * tap_l3 + 0.20 * tap_l4;
            let in_r = 0.30 * tap_r1 + 0.26 * tap_r2 + 0.24 * tap_r3 + 0.20 * tap_r4;
            // 轻量全通扩散（173 / 211 样本），柔化铜碗早期反射并延展尾音
            let d_l = self.diff_buf_l[(self.diff_pos + 256 - 173) & 255];
            let d_r = self.diff_buf_r[(self.diff_pos + 256 - 211) & 255];
            let g = 0.52_f32;
            let ap_l = flush_denormal(d_l - g * in_l);
            let ap_r = flush_denormal(d_r - g * in_r);
            self.diff_buf_l[self.diff_pos] = flush_denormal(in_l + g * ap_l);
            self.diff_buf_r[self.diff_pos] = flush_denormal(in_r + g * ap_r);
            self.diff_pos = (self.diff_pos + 1) & 255;
            (ap_l, ap_r)
        } else {
            (0.60 * tap_l1 + 0.40 * tap_l2, 0.60 * tap_r1 + 0.40 * tap_r2)
        };
        let room_lp_coeff = if spec.is_suona { 0.16 } else { 0.24 };
        self.room_lp_l = flush_denormal(self.room_lp_l + (wet_l - self.room_lp_l) * room_lp_coeff);
        self.room_lp_r = flush_denormal(self.room_lp_r + (wet_r - self.room_lp_r) * room_lp_coeff);

        let out_l = soft_limit(dry + self.room_lp_l * spec.room_mix);
        let out_r = soft_limit(dry + self.room_lp_r * spec.room_mix);

        // 静音自动休眠
        if !self.gate && out_l.abs() < 1.5e-5 && out_r.abs() < 1.5e-5 {
            self.tail_silent_samples += 1;
            if self.tail_silent_samples > (self.sr * 0.08) as u32 {
                self.active = false;
            }
        } else {
            self.tail_silent_samples = 0;
        }

        (out_l, out_r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reed_dwg_all_profiles_render_finite_clean_audio() {
        let cases = [
            (ReedProfile::Hulusi, 392.0, 440.0),
            (ReedProfile::Bawu, 349.23, 392.0),
            (ReedProfile::Lusheng, 349.23, 440.0),
            (ReedProfile::Suona, 440.0, 587.33),
            (ReedProfile::SuonaTraditional, 392.0, 523.25),
        ];
        for (prof, f1, f2) in cases {
            let mut v = ReedDwgVoice::new();
            v.set_profile(prof);
            v.note_on_hz(48_000.0, f1, 0.85, false, 48.0, 5.2, 16.0, 120.0);
            let mut peak = 0.0_f32;
            for i in 0..24_000 {
                if i == 12_000 {
                    v.note_on_hz(48_000.0, f2, 0.82, true, 52.0, 5.2, 16.0, 120.0);
                }
                let (l, r) = v.process_stereo();
                assert!(l.is_finite() && r.is_finite());
                peak = peak.max(l.abs()).max(r.abs());
            }
            assert!(
                peak > 0.05 && peak < 0.99,
                "profile {prof:?} peak {peak} out of range"
            );
            v.note_off();
            for _ in 0..24_000 {
                let (l, r) = v.process_stereo();
                assert!(l.is_finite() && r.is_finite());
            }
        }
    }
}
