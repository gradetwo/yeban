//! 零堆分配中国古乐金石体鸣物理建模引擎（编钟、编磬）。
//!
//! 基于真实青铜编钟（曾侯乙合瓦形双音钟）与石灰岩/玉石编磬（L 形弯曲板模态）声学物理，
//! 并对标真实录音（CTIS）标定非谐模态频率比与衰减斜率：
//! - [`MetallophoneProfile::Bianzhong`]（编钟）：
//!   - 实测青铜钟非谐模态比（`1.000x, 2.862x, 4.488x, 8.47x, 8.98x, 9.50x, 10.37x, 11.09x` 等），
//!     几乎无八度偶次谐波（真实合瓦形钟声学特性）；
//!   - 铸造青铜壁微不对称引起的**模态双峰拍频（Doublet Warble）**，带来鲜活温润的古铜律动；
//!   - 裹布木槌柔和撞击瞬态 + 中高速青铜阻尼（基音约 2.2–2.8 s，高频铜辉 0.2–0.5 s 融于温润基音）。
//! - [`MetallophoneProfile::Bianqing`]（编磬）：
//!   - L 形青石/玉石磬板弯曲振动非谐模态（`1.000x, 1.32x, 2.04x, 2.55x, 3.22x, 4.18x, 5.36x, 6.75x`），
//!     模态更稀疏纯净、高频晶莹通透、无青铜浑厚拍频；
//!   - 硬木槌清脆敲击瞬态 + 清澈绵长的石韵余音。

#![forbid(unsafe_code)]

use crate::math::flush_denormal;

/// 最大并发模态数（每阶含相位与独立指数衰减）。
const MAX_MODES: usize = 16;
/// 礼乐大厅立体声早期反射环形缓冲区长度（2 的幂）。
const HALL_BUF_LEN: usize = 4096;

/// 金石体鸣乐器物理配置档案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetallophoneProfile {
    /// 编钟（曾侯乙合瓦形青铜钟，浑厚非谐青铜律动与双峰拍频）。
    Bianzhong,
    /// 编磬（L 形石灰岩/玉石磬，晶莹清脆稀疏弯曲模态）。
    Bianqing,
}

/// 轻量二阶带通滤波器，用于物理敲击槌头瞬态塑形。
#[derive(Debug, Clone, Copy)]
struct MalletBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl MalletBiquad {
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

    fn set_bandpass(&mut self, sr: f32, hz: f32, q: f32) {
        let fc = hz.clamp(60.0, sr * 0.44);
        let qv = q.clamp(0.4, 12.0);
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
}

/// 快速无分支双曲正切近似。
#[inline]
fn fast_tanh(x: f32) -> f32 {
    let xc = x.clamp(-4.5, 4.5);
    let x2 = xc * xc;
    xc * (27.0 + x2) / (27.0 + 9.0 * x2)
}

/// 透明软限幅器：$|x| \le 0.72$ 严格线性无互调失真。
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

/// 单阶模态物理描述（频率比、微拍频偏移、相对振幅、基础衰减秒数、立体声像偏移）。
#[derive(Debug, Clone, Copy)]
struct ModeDef {
    ratio: f32,
    detune_hz: f32,
    amp: f32,
    tau_s: f32,
    pan: f32,
}

/// 编钟 14 阶实测合瓦形青铜模态表（含双峰拍频对）。
const BIANZHONG_MODES: [ModeDef; 14] = [
    // 基音双峰（微弱 1.1 Hz 铸铜壁拍频，带来鲜活古铜呼吸）
    ModeDef {
        ratio: 1.000,
        detune_hz: 0.0,
        amp: 0.68,
        tau_s: 2.35,
        pan: -0.06,
    },
    ModeDef {
        ratio: 1.000,
        detune_hz: 1.15,
        amp: 0.34,
        tau_s: 2.10,
        pan: 0.06,
    },
    // 鼓部/篆间次低青铜共鸣（~2.86x，对标 CTIS 实测 947/331 = 2.862x）
    ModeDef {
        ratio: 2.862,
        detune_hz: 0.0,
        amp: 0.24,
        tau_s: 1.18,
        pan: -0.14,
    },
    ModeDef {
        ratio: 2.862,
        detune_hz: 1.85,
        amp: 0.14,
        tau_s: 1.05,
        pan: 0.14,
    },
    // 亮铜核心泛音（~4.488x，对标 CTIS 实测 1486/331 = 4.488x）
    ModeDef {
        ratio: 4.488,
        detune_hz: 0.0,
        amp: 0.42,
        tau_s: 0.84,
        pan: -0.18,
    },
    ModeDef {
        ratio: 4.488,
        detune_hz: 2.40,
        amp: 0.22,
        tau_s: 0.72,
        pan: 0.18,
    },
    // 过渡青铜壳体模态
    ModeDef {
        ratio: 6.180,
        detune_hz: 0.0,
        amp: 0.11,
        tau_s: 0.48,
        pan: 0.12,
    },
    ModeDef {
        ratio: 7.420,
        detune_hz: 0.0,
        amp: 0.09,
        tau_s: 0.36,
        pan: -0.15,
    },
    // 高频铜辉簇（对标 CTIS 实测 8.47x, 8.98x, 9.50x, 10.37x, 11.09x）
    ModeDef {
        ratio: 8.472,
        detune_hz: 0.0,
        amp: 0.16,
        tau_s: 0.34,
        pan: -0.22,
    },
    ModeDef {
        ratio: 8.984,
        detune_hz: 0.0,
        amp: 0.19,
        tau_s: 0.30,
        pan: 0.20,
    },
    ModeDef {
        ratio: 9.496,
        detune_hz: 0.0,
        amp: 0.20,
        tau_s: 0.27,
        pan: -0.18,
    },
    ModeDef {
        ratio: 10.366,
        detune_hz: 0.0,
        amp: 0.16,
        tau_s: 0.23,
        pan: 0.22,
    },
    ModeDef {
        ratio: 11.089,
        detune_hz: 0.0,
        amp: 0.12,
        tau_s: 0.18,
        pan: -0.12,
    },
    ModeDef {
        ratio: 12.640,
        detune_hz: 0.0,
        amp: 0.05,
        tau_s: 0.12,
        pan: 0.16,
    },
];

/// 编磬 10 阶 L 形石灰岩/玉石板弯曲模态表（稀疏晶莹、洁净无浑浊拍频）。
const BIANQING_MODES: [ModeDef; 10] = [
    // 纯净玉石主弯曲模态（极微 0.35 Hz 自然石材微振）
    ModeDef {
        ratio: 1.000,
        detune_hz: 0.0,
        amp: 0.86,
        tau_s: 2.05,
        pan: -0.04,
    },
    ModeDef {
        ratio: 1.000,
        detune_hz: 0.35,
        amp: 0.16,
        tau_s: 1.85,
        pan: 0.04,
    },
    // 次级弯曲模态（对标 CTIS 编磬 1200/910 = 1.319x）
    ModeDef {
        ratio: 1.319,
        detune_hz: 0.0,
        amp: 0.22,
        tau_s: 1.15,
        pan: 0.12,
    },
    // 晶莹石韵泛音（对标 CTIS 1801/910 = 1.98x 与 2318/910 = 2.55x）
    ModeDef {
        ratio: 1.985,
        detune_hz: 0.0,
        amp: 0.34,
        tau_s: 0.88,
        pan: -0.14,
    },
    ModeDef {
        ratio: 2.548,
        detune_hz: 0.0,
        amp: 0.24,
        tau_s: 0.68,
        pan: 0.16,
    },
    ModeDef {
        ratio: 3.240,
        detune_hz: 0.0,
        amp: 0.19,
        tau_s: 0.48,
        pan: -0.18,
    },
    ModeDef {
        ratio: 4.180,
        detune_hz: 0.0,
        amp: 0.10,
        tau_s: 0.30,
        pan: 0.18,
    },
    ModeDef {
        ratio: 5.360,
        detune_hz: 0.0,
        amp: 0.07,
        tau_s: 0.21,
        pan: -0.14,
    },
    ModeDef {
        ratio: 6.750,
        detune_hz: 0.0,
        amp: 0.045,
        tau_s: 0.14,
        pan: 0.14,
    },
    ModeDef {
        ratio: 8.220,
        detune_hz: 0.0,
        amp: 0.025,
        tau_s: 0.09,
        pan: -0.10,
    },
];

/// 零堆分配金石体鸣物理建模声部（编钟、编磬）。
#[derive(Debug, Clone)]
pub struct MetallophoneModalVoice {
    sr: f32,
    profile: MetallophoneProfile,
    active: bool,
    gate: bool,

    // 16 阶模态复数/正弦共振状态（使用稳定旋转振荡器避免每样本 sinf 开销）
    mode_count: usize,
    mode_re: [f32; MAX_MODES],
    mode_im: [f32; MAX_MODES],
    mode_cos: [f32; MAX_MODES],
    mode_sin: [f32; MAX_MODES],
    mode_dec_sustain: [f32; MAX_MODES],
    mode_dec_release: [f32; MAX_MODES],
    mode_pan_l: [f32; MAX_MODES],
    mode_pan_r: [f32; MAX_MODES],
    mode_atk: f32,
    mode_atk_coeff: f32,

    // 物理敲击槌头瞬态
    mallet_env: f32,
    mallet_dec: f32,
    mallet_gain: f32,
    mallet_bp_low: MalletBiquad,
    mallet_bp_high: MalletBiquad,
    rng: u32,
    expression: f32,

    // 礼乐大厅立体声早期反射
    hall_buf_l: [f32; HALL_BUF_LEN],
    hall_buf_r: [f32; HALL_BUF_LEN],
    hall_pos: usize,
    hall_lp_l: f32,
    hall_lp_r: f32,
    tail_silent_samples: u32,
}

impl Default for MetallophoneModalVoice {
    fn default() -> Self {
        Self::new()
    }
}

impl MetallophoneModalVoice {
    /// 创建零堆分配金石体鸣声部。
    #[must_use]
    pub fn new() -> Self {
        Self {
            sr: 48_000.0,
            profile: MetallophoneProfile::Bianzhong,
            active: false,
            gate: false,
            mode_count: 0,
            mode_re: [0.0; MAX_MODES],
            mode_im: [0.0; MAX_MODES],
            mode_cos: [1.0; MAX_MODES],
            mode_sin: [0.0; MAX_MODES],
            mode_dec_sustain: [0.999; MAX_MODES],
            mode_dec_release: [0.998; MAX_MODES],
            mode_pan_l: [0.707; MAX_MODES],
            mode_pan_r: [0.707; MAX_MODES],
            mode_atk: 0.0,
            mode_atk_coeff: 0.05,
            mallet_env: 0.0,
            mallet_dec: 0.99,
            mallet_gain: 0.15,
            mallet_bp_low: MalletBiquad::identity(),
            mallet_bp_high: MalletBiquad::identity(),
            rng: 0x61C8_8647,
            expression: 1.0,
            hall_buf_l: [0.0; HALL_BUF_LEN],
            hall_buf_r: [0.0; HALL_BUF_LEN],
            hall_pos: 0,
            hall_lp_l: 0.0,
            hall_lp_r: 0.0,
            tail_silent_samples: 0,
        }
    }

    /// 切换编钟 / 编磬物理档案。
    pub fn set_profile(&mut self, profile: MetallophoneProfile) {
        self.profile = profile;
    }

    /// 返回是否处于发声或余韵衰减状态。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 设置实时音量表现力缩放。
    pub fn set_expression(&mut self, scale: f32) {
        self.expression = scale.clamp(0.25, 1.45);
    }

    /// 重置全部模态与反射状态。
    pub fn reset(&mut self) {
        self.active = false;
        self.gate = false;
        self.mode_count = 0;
        self.mode_re.fill(0.0);
        self.mode_im.fill(0.0);
        self.mallet_env = 0.0;
        self.mallet_bp_low.reset();
        self.mallet_bp_high.reset();
        self.hall_buf_l.fill(0.0);
        self.hall_buf_r.fill(0.0);
        self.hall_pos = 0;
        self.hall_lp_l = 0.0;
        self.hall_lp_r = 0.0;
        self.tail_silent_samples = 0;
    }

    /// 触发敲击（支持音高、力度与释放时长微调）。
    pub fn note_on_hz(&mut self, sample_rate: f32, f0_hz: f32, vel_norm: f32, release_ms: f32) {
        let sr = sample_rate.max(8_000.0);
        self.sr = sr;
        let f0 = f0_hz.clamp(80.0, sr * 0.22);
        let vel = vel_norm.clamp(0.08, 1.0);
        let nyq_lim = sr * 0.43;

        let modes: &[ModeDef] = match self.profile {
            MetallophoneProfile::Bianzhong => &BIANZHONG_MODES,
            MetallophoneProfile::Bianqing => &BIANQING_MODES,
        };

        // 力度越高，高阶铜辉/石韵越亮；音区越高，自然衰减越短
        let pitch_tau_scale = libm::powf((330.0 / f0).clamp(0.30, 1.85), 0.42);
        let rel_scale = (release_ms / 320.0).clamp(0.55, 1.65);

        let mut idx = 0_usize;
        for m in modes {
            if idx >= MAX_MODES {
                break;
            }
            let mf = f0 * m.ratio + m.detune_hz;
            if mf < 40.0 || mf >= nyq_lim {
                continue;
            }
            let w = core::f32::consts::TAU * mf / sr;
            self.mode_cos[idx] = libm::cosf(w);
            self.mode_sin[idx] = libm::sinf(w);

            // 力度亮度权重：高阶模态对击打力度更敏感
            let bright_pow = if m.ratio <= 1.05 {
                0.85
            } else {
                1.15 + 0.12 * (m.ratio.min(8.0) - 1.0)
            };
            let amp = m.amp * libm::powf(vel, bright_pow) * (0.65 + 0.35 * self.expression);
            // 叠加保留微弱前音余韵（防止连击截断喀哒声），同时注入新敲击能量
            self.mode_re[idx] *= 0.22;
            self.mode_im[idx] = self.mode_im[idx] * 0.22 + amp;

            let tau_sus = (m.tau_s * pitch_tau_scale).max(0.045);
            let tau_rel = (tau_sus * 0.58 * rel_scale).max(0.035);
            self.mode_dec_sustain[idx] = libm::expf(-1.0 / (tau_sus * sr));
            self.mode_dec_release[idx] = libm::expf(-1.0 / (tau_rel * sr));

            let angle = (m.pan.clamp(-0.6, 0.6) + 1.0) * core::f32::consts::FRAC_PI_4;
            self.mode_pan_l[idx] = libm::cosf(angle);
            self.mode_pan_r[idx] = libm::sinf(angle);
            idx += 1;
        }
        self.mode_count = idx;

        // 2-3 ms 极短软起音防止样本级跳变，同时保留金石敲击瞬态爆发
        let atk_ms = match self.profile {
            MetallophoneProfile::Bianzhong => 2.2,
            MetallophoneProfile::Bianqing => 1.2,
        };
        self.mode_atk = 0.0;
        self.mode_atk_coeff = 1.0 - libm::expf(-3.5 / (atk_ms * 0.001 * sr).max(6.0));

        // 物理敲击槌头瞬态配置
        match self.profile {
            MetallophoneProfile::Bianzhong => {
                // 裹布木槌撞击青铜钟壁：温厚木槌闷响 + 短促铜击闪光
                self.mallet_bp_low
                    .set_bandpass(sr, (f0 * 1.45).clamp(240.0, 920.0), 1.4);
                self.mallet_bp_high
                    .set_bandpass(sr, (f0 * 8.2).clamp(1800.0, 4200.0), 1.8);
                self.mallet_dec = libm::expf(-4.5 / (0.0075 * sr).max(8.0));
                self.mallet_gain = 0.24 * vel;
            }
            MetallophoneProfile::Bianqing => {
                // 硬木槌清脆敲击青石/玉石磬面：短促清脆石击声
                self.mallet_bp_low
                    .set_bandpass(sr, (f0 * 1.85).clamp(420.0, 1600.0), 1.8);
                self.mallet_bp_high
                    .set_bandpass(sr, (f0 * 4.5).clamp(2200.0, 5200.0), 2.1);
                self.mallet_dec = libm::expf(-5.0 / (0.0042 * sr).max(6.0));
                self.mallet_gain = 0.26 * vel;
            }
        }
        self.mallet_env = 1.0;
        self.gate = true;
        self.active = true;
        self.tail_silent_samples = 0;
    }

    /// 释放按键（金石体鸣保留自然余韵，仅温和加速尾音阻尼）。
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

        self.mode_atk += (1.0 - self.mode_atk) * self.mode_atk_coeff;

        let mut sum_l = 0.0_f32;
        let mut sum_r = 0.0_f32;
        let mut energy = 0.0_f32;

        for i in 0..self.mode_count {
            let re = self.mode_re[i];
            let im = self.mode_im[i];
            let dec = if self.gate {
                self.mode_dec_sustain[i]
            } else {
                self.mode_dec_release[i]
            };
            let n_re = flush_denormal((re * self.mode_cos[i] - im * self.mode_sin[i]) * dec);
            let n_im = flush_denormal((re * self.mode_sin[i] + im * self.mode_cos[i]) * dec);
            self.mode_re[i] = n_re;
            self.mode_im[i] = n_im;

            sum_l += n_re * self.mode_pan_l[i];
            sum_r += n_re * self.mode_pan_r[i];
            energy += n_re.abs() + n_im.abs();
        }

        sum_l *= self.mode_atk;
        sum_r *= self.mode_atk;

        // 槌头物理撞击瞬态
        let mallet = if self.mallet_env > 1.0e-4 {
            let n = self.next_noise();
            let lo = self.mallet_bp_low.process(n);
            let hi = self.mallet_bp_high.process(n);
            let sig = match self.profile {
                MetallophoneProfile::Bianzhong => {
                    (0.68 * lo + 0.32 * hi) * self.mallet_env * self.mallet_gain
                }
                MetallophoneProfile::Bianqing => {
                    (0.35 * lo + 0.65 * hi) * self.mallet_env * self.mallet_gain
                }
            };
            self.mallet_env = flush_denormal(self.mallet_env * self.mallet_dec);
            sig
        } else {
            0.0
        };

        let out_scale = match self.profile {
            MetallophoneProfile::Bianzhong => 0.36,
            MetallophoneProfile::Bianqing => 0.44,
        };
        let dry_l = (sum_l + mallet) * out_scale;
        let dry_r = (sum_r + mallet) * out_scale;

        // 礼乐大厅立体声早期反射
        self.hall_buf_l[self.hall_pos] = dry_l;
        self.hall_buf_r[self.hall_pos] = dry_r;
        let mask = HALL_BUF_LEN - 1;
        let wet_l = 0.48 * self.hall_buf_l[(self.hall_pos + HALL_BUF_LEN - 571) & mask]
            + 0.32 * self.hall_buf_r[(self.hall_pos + HALL_BUF_LEN - 1327) & mask]
            + 0.20 * self.hall_buf_l[(self.hall_pos + HALL_BUF_LEN - 2411) & mask];
        let wet_r = 0.48 * self.hall_buf_r[(self.hall_pos + HALL_BUF_LEN - 643) & mask]
            + 0.32 * self.hall_buf_l[(self.hall_pos + HALL_BUF_LEN - 1481) & mask]
            + 0.20 * self.hall_buf_r[(self.hall_pos + HALL_BUF_LEN - 2657) & mask];
        self.hall_pos = (self.hall_pos + 1) & mask;

        let lp_c = match self.profile {
            MetallophoneProfile::Bianzhong => 0.22,
            MetallophoneProfile::Bianqing => 0.30,
        };
        self.hall_lp_l = flush_denormal(self.hall_lp_l + (wet_l - self.hall_lp_l) * lp_c);
        self.hall_lp_r = flush_denormal(self.hall_lp_r + (wet_r - self.hall_lp_r) * lp_c);

        let hall_mix = match self.profile {
            MetallophoneProfile::Bianzhong => 0.30,
            MetallophoneProfile::Bianqing => 0.26,
        };
        let out_l = soft_limit(dry_l + self.hall_lp_l * hall_mix);
        let out_r = soft_limit(dry_r + self.hall_lp_r * hall_mix);

        if energy < 4.0e-5
            && self.mallet_env < 1.0e-4
            && out_l.abs() < 1.5e-5
            && out_r.abs() < 1.5e-5
        {
            self.tail_silent_samples += 1;
            if self.tail_silent_samples > (self.sr * 0.12) as u32 {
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
    fn metallophone_modal_both_profiles_render_clean_decay() {
        for (prof, f0) in [
            (MetallophoneProfile::Bianzhong, 329.63),
            (MetallophoneProfile::Bianqing, 587.33),
        ] {
            let mut v = MetallophoneModalVoice::new();
            v.set_profile(prof);
            v.note_on_hz(48_000.0, f0, 0.88, 320.0);
            let mut peak = 0.0_f32;
            for _ in 0..48_000 {
                let (l, r) = v.process_stereo();
                assert!(l.is_finite() && r.is_finite());
                peak = peak.max(l.abs()).max(r.abs());
            }
            assert!(
                peak > 0.12 && peak < 0.99,
                "profile {prof:?} peak {peak} out of range"
            );
            v.note_off();
            for _ in 0..48_000 {
                let (l, r) = v.process_stereo();
                assert!(l.is_finite() && r.is_finite());
            }
        }
    }
}
