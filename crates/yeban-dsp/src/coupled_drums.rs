//! 唐代膜鸣鼓族物理建模引擎：双面耦合鼓膜 Bessel 模态 + 鼓腔空气耦合 + 张力非线性滑音 + 双杖交替微差。
//!
//! 覆盖 5 件唐代燕乐/龟兹/西凉膜鸣鼓类：
//! - **羯鼓** (`CoupledTangJieguEngine`, P0)：细腰双面漆木鼓、两杖击打，清脆紧致、支持“头如青山峰，手如白雨点”高速滚奏；
//! - **毛员鼓** (`CoupledTangMaoyuanguEngine`, P1)：大型深腔双面腰鼓，低频浑厚饱满；
//! - **都昙鼓** (`CoupledTangDutanguEngine`, P1)：小细腰鼓，鼓面更紧、高音干脆利落；
//! - **答腊鼓** (`CoupledTangDalaguEngine`, P1)：阔面扁圆龟兹鼓，中频厚实带边击拍感；
//! - **鸡娄鼓** (`CoupledTangJilouguEngine`, P1)：腋夹小高音鼓，短促紧绷、重音锋利。

#![allow(clippy::too_many_arguments)]

const DRUM_VOICES: usize = 8;
const DRUM_MODES: usize = 14;
const TWO_PI: f32 = core::f32::consts::TAU;

/// 圆形张紧皮膜 + 背面皮膜/腔体耦合 + 鼓框木击的标准模态频率比（以主模 (0,1) 为 1.0）。
/// 索引 0 为双面空气耦合低模（反对称腔模），索引 1..12 为圆膜 Bessel J_mn 零点，索引 12..14 为鼓框/边击木振模。
const BESSEL_RATIOS: [f32; DRUM_MODES] = [
    0.86,  // 0: 空气腔-双面耦合低模 (air-loaded cavity mode)
    1.000, // 1: (0,1) 基频主模
    1.593, // 2: (1,1) 首非对称模（边击强）
    2.136, // 3: (2,1)
    2.295, // 4: (0,2) 轴对称二阶（心击强）
    2.653, // 5: (3,1)
    2.917, // 6: (1,2)
    3.155, // 7: (4,1)
    3.500, // 8: (2,2)
    3.598, // 9: (0,3) 轴对称三阶
    3.652, // 10: (5,1)
    4.059, // 11: (3,2)
    4.850, // 12: 鼓框/漆木壳共鸣模 1
    6.320, // 13: 鼓框/边击木瞬态模 2
];

/// 各模态是否为轴对称（心击敏感）还是高阶周向（边击敏感）：0.0=纯心击，1.0=纯边击。
const MODE_EDGE_BIAS: [f32; DRUM_MODES] = [
    0.10, 0.08, 0.72, 0.85, 0.15, 0.90, 0.65, 0.94, 0.78, 0.22, 0.96, 0.86, 0.88, 0.95,
];

/// 膜鸣鼓物理参数集。
#[derive(Debug, Clone, Copy)]
pub struct MembranophoneParams {
    /// 默认自然基频（Hz），用于音高映射中心。
    pub nominal_f0: f32,
    /// 允许的基频下限（Hz）。
    pub min_f0: f32,
    /// 允许的基频上限（Hz）。
    pub max_f0: f32,
    /// 双面空气耦合腔模与主模的频率比（细腰鼓约 0.84..0.90，大深腔鼓约 0.76..0.82，扁鼓约 0.92）。
    pub cavity_ratio: f32,
    /// 空气腔耦合增益（控制低频胸腔感）。
    pub cavity_gain: f32,
    /// 基频主模 T60 衰减时间（秒）。
    pub base_decay_s: f32,
    /// 高频模态相对衰减加速指数（越大高次皮膜泛音越快收敛）。
    pub hi_damp_exp: f32,
    /// 大力度击打时的皮膜张力非线性音高上冲（半音，击打后快速滑回基频）。
    pub pitch_drop_semi: f32,
    /// 张力滑音时间常数（秒，通常 0.016..0.045）。
    pub pitch_drop_tau_s: f32,
    /// 鼓槌/竹杖敲击瞬态持续时间（秒，0.0012..0.0045）。
    pub stick_ms: f32,
    /// 鼓槌高频明亮度（0.0..1.0）。
    pub stick_bright: f32,
    /// 鼓槌噪声/木击瞬态增益。
    pub stick_gain: f32,
    /// 鼓框/边击高次模态增益。
    pub rim_gain: f32,
    /// 默认击打位置（0.0=鼓心，1.0=鼓边）。
    pub default_strike_pos: f32,
    /// 输出低通滤波系数（控制皮膜暖度）。
    pub out_lp_alpha: f32,
    /// 输出高通截止（Hz，去直流与次声）。
    pub out_hp_hz: f32,
    /// 线性预驱动增益（严格留足 headroom 防止 tanhf 削波）。
    pub output_drive: f32,
}

#[derive(Clone, Copy)]
struct DrumMode {
    u: f32,
    v: f32,
    base_freq: f32,
    r: f32,
    gain: f32,
    /// 模态对张力滑音的敏感度（皮膜模态=1.0，鼓框木模=0.12）。
    tension_sens: f32,
}

impl DrumMode {
    #[inline]
    fn zero() -> Self {
        Self {
            u: 0.0,
            v: 0.0,
            base_freq: 200.0,
            r: 0.999,
            gain: 0.0,
            tension_sens: 1.0,
        }
    }
}

#[derive(Clone)]
struct DrumVoice {
    active: bool,
    age: u64,
    modes: [DrumMode; DRUM_MODES],
    /// 张力非线性音高滑音包络（初值为 pitch_drop_semi * vel^1.3，指数衰减到 0）。
    pitch_env_semi: f32,
    pitch_env_decay: f32,
    /// 鼓槌接触脉冲与瞬态带通皮击噪。
    stick_samples_left: usize,
    stick_samples_total: usize,
    stick_amp: f32,
    stick_lp: f32,
    stick_hp: f32,
    stick_prev_x: f32,
    stick_bright: f32,
    /// 简易线性同余白噪种子（用于每声部独立的皮击木击瞬态）。
    rng: u32,
}

impl DrumVoice {
    fn new(seed: u32) -> Self {
        Self {
            active: false,
            age: 0,
            modes: [DrumMode::zero(); DRUM_MODES],
            pitch_env_semi: 0.0,
            pitch_env_decay: 0.998,
            stick_samples_left: 0,
            stick_samples_total: 1,
            stick_amp: 0.0,
            stick_lp: 0.0,
            stick_hp: 0.0,
            stick_prev_x: 0.0,
            stick_bright: 0.6,
            rng: seed.max(1),
        }
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let bits = (self.rng >> 8) as f32 * (1.0 / 16_777_216.0);
        bits * 2.0 - 1.0
    }

    fn strike(
        &mut self,
        sr: f32,
        f0: f32,
        velocity: f32,
        strike_pos: f32,
        params: &MembranophoneParams,
        decay_scale: f32,
        pitch_drop_scale: f32,
        stick_scale: f32,
        rim_scale: f32,
        cavity_scale: f32,
        age: u64,
    ) {
        self.active = true;
        self.age = age;
        let vel = velocity.clamp(0.05, 1.0);
        let pos = strike_pos.clamp(0.0, 1.0);
        let inv_sr = 1.0 / sr.max(8000.0);

        // 张力非线性音高上冲：大力击打时皮膜瞬时张紧，音高先高后落
        self.pitch_env_semi =
            (params.pitch_drop_semi * pitch_drop_scale * libm::powf(vel, 1.35)).clamp(0.0, 4.5);
        self.pitch_env_decay = libm::expf(-inv_sr / params.pitch_drop_tau_s.max(0.004));

        // 鼓槌半正弦接触脉宽
        let stick_n = ((params.stick_ms * 0.001 * sr) as usize).clamp(8, 320);
        self.stick_samples_left = stick_n;
        self.stick_samples_total = stick_n;
        self.stick_amp = params.stick_gain * stick_scale * libm::powf(vel, 1.15);
        self.stick_bright =
            (params.stick_bright * (0.72 + 0.38 * vel + 0.25 * pos)).clamp(0.15, 0.96);
        self.stick_lp = 0.0;
        self.stick_hp = 0.0;
        self.stick_prev_x = 0.0;

        let nyq_lim = 0.44 * sr;
        let base_t60 = (params.base_decay_s * decay_scale * (0.78 + 0.30 * vel)).clamp(0.04, 2.2);

        for i in 0..DRUM_MODES {
            let ratio = if i == 0 {
                params.cavity_ratio
            } else {
                BESSEL_RATIOS[i]
            };
            let freq = f0 * ratio;
            if freq >= nyq_lim || freq < 28.0 {
                self.modes[i].gain = 0.0;
                self.modes[i].u = 0.0;
                self.modes[i].v = 0.0;
                continue;
            }
            let edge_bias = MODE_EDGE_BIAS[i];
            let pos_weight =
                (1.0 - edge_bias) * (1.0 - 0.65 * pos) + edge_bias * (0.22 + 0.88 * pos);

            let mode_gain = if i == 0 {
                params.cavity_gain * cavity_scale * pos_weight * vel
            } else if i == 1 {
                1.00 * pos_weight * vel
            } else if i >= 12 {
                // 鼓框/边击木振模
                params.rim_gain * rim_scale * pos_weight * libm::powf(vel, 1.25) * 0.42
            } else {
                let roll = libm::powf(ratio, -(0.88 - 0.30 * vel));
                let rim_boost = 1.0 + 0.45 * (rim_scale - 1.0) * edge_bias;
                roll * pos_weight * vel * 0.72 * rim_boost.clamp(0.35, 1.85)
            };

            // 高频模态更快衰减；空气腔模衰减略快于基频
            let t60_i = if i == 0 {
                base_t60 * 0.72
            } else if i >= 12 {
                (base_t60 * 0.16).clamp(0.015, 0.12)
            } else {
                (base_t60 / libm::powf(ratio, params.hi_damp_exp)).clamp(0.018, base_t60)
            };

            let r = libm::expf(-6.907_755_4 / (t60_i * sr).max(24.0)).clamp(0.85, 0.999_85);
            // 软重置并注入初始速度激励（保持相位零起点防爆音）
            self.modes[i].base_freq = freq;
            self.modes[i].r = r;
            self.modes[i].gain = mode_gain;
            self.modes[i].tension_sens = if i >= 12 {
                0.10
            } else if i == 0 {
                0.55
            } else {
                1.0
            };
            self.modes[i].u *= 0.62;
            self.modes[i].v = self.modes[i].v * 0.62 + mode_gain * 0.12;
        }
    }

    #[inline]
    fn tick(&mut self, sr: f32) -> f32 {
        if !self.active {
            return 0.0;
        }
        let inv_sr = 1.0 / sr.max(8000.0);

        // 鼓槌接触脉冲（半正弦 + 皮击木击噪声）
        let mut stick_out = 0.0_f32;
        let mut impulse = 0.0_f32;
        if self.stick_samples_left > 0 {
            let idx = self.stick_samples_total - self.stick_samples_left;
            let phase = (idx as f32 + 0.5) / self.stick_samples_total as f32;
            let env = 0.5 * (1.0 - libm::cosf(TWO_PI * phase));
            let n = self.next_noise();
            let alpha_lp = (0.12 + 0.58 * self.stick_bright).clamp(0.10, 0.82);
            self.stick_lp += alpha_lp * (n - self.stick_lp);
            // 简易一阶高通去掉低频隆隆声，突出木杖击皮的“哒/啪”
            let hp = 0.84 * (self.stick_hp + self.stick_lp - self.stick_prev_x);
            self.stick_prev_x = self.stick_lp;
            self.stick_hp = hp;
            impulse = env * self.stick_amp * 0.22;
            stick_out = env * env * (0.76 * hp + 0.24 * env) * self.stick_amp * 0.68;
            self.stick_samples_left -= 1;
        }

        // 张力非线性音高比
        let pitch_mult = if self.pitch_env_semi > 0.002 {
            let m = libm::exp2f(self.pitch_env_semi / 12.0);
            self.pitch_env_semi *= self.pitch_env_decay;
            m
        } else {
            self.pitch_env_semi = 0.0;
            1.0
        };

        let mut modal_sum = 0.0_f32;
        let mut energy = 0.0_f32;
        for m in &mut self.modes {
            if m.gain <= 1.0e-6 {
                continue;
            }
            let f_inst = m.base_freq * (1.0 + (pitch_mult - 1.0) * m.tension_sens);
            let w = (TWO_PI * f_inst * inv_sr).min(2.75);
            let c = libm::cosf(w);
            let s = libm::sinf(w);
            let u_next = m.r * (c * m.u - s * m.v);
            let v_next = m.r * (s * m.u + c * m.v) + impulse * m.gain;
            m.u = u_next;
            m.v = v_next;
            modal_sum += u_next * m.gain;
            energy += u_next * u_next + v_next * v_next;
        }

        if self.stick_samples_left == 0 && energy < 1.0e-11 {
            self.active = false;
        }
        modal_sum * 0.36 + stick_out * 0.42
    }
}

/// 通用唐代双面耦合膜鸣鼓物理内核（支持 4 复音连击/滚奏、两杖交替、心/边击位控制与 40 维 HL 标定）。
#[derive(Clone)]
pub struct CoupledMembranophoneEngine {
    sr: f32,
    params: MembranophoneParams,
    voices: [DrumVoice; DRUM_VOICES],
    strike_counter: u64,
    /// 当前控制击打位置（0.0=鼓心，1.0=鼓边）。
    strike_pos: f32,
    /// 40 维 HL 标定缩放参数。
    decay_scale: f32,
    pitch_drop_scale: f32,
    stick_scale: f32,
    rim_scale: f32,
    cavity_scale: f32,
    drive_scale: f32,
    /// 输出滤波状态（暖化低通 + 直流高通）。
    lp_state: f32,
    hp_state: f32,
    hp_prev_x: f32,
    hp_r: f32,
}

impl CoupledMembranophoneEngine {
    /// 公共物理建模接口/参数。
    #[must_use]
    pub fn new(sr: f32, params: MembranophoneParams) -> Self {
        let sr_c = sr.max(8000.0);
        let hp_r = libm::expf(-TWO_PI * params.out_hp_hz / sr_c).clamp(0.90, 0.999);
        Self {
            sr: sr_c,
            params,
            voices: [
                DrumVoice::new(0x1357_2468),
                DrumVoice::new(0x2468_3579),
                DrumVoice::new(0x3579_468A),
                DrumVoice::new(0x468A_579B),
                DrumVoice::new(0x579B_68AC),
                DrumVoice::new(0x68AC_79BD),
                DrumVoice::new(0x79BD_8ACE),
                DrumVoice::new(0x8ACE_9BDF),
            ],
            strike_counter: 0,
            strike_pos: params.default_strike_pos,
            decay_scale: 1.0,
            pitch_drop_scale: 1.0,
            stick_scale: 1.0,
            rim_scale: 1.0,
            cavity_scale: 1.0,
            drive_scale: 1.0,
            lp_state: 0.0,
            hp_state: 0.0,
            hp_prev_x: 0.0,
            hp_r,
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        for (i, v) in self.voices.iter_mut().enumerate() {
            *v = DrumVoice::new(0x1357_2468_u32.wrapping_add((i as u32) * 0x1111_1111));
        }
        self.strike_counter = 0;
        self.lp_state = 0.0;
        self.hp_state = 0.0;
        self.hp_prev_x = 0.0;
    }

    /// 公共物理建模接口/参数。
    pub fn set_strike_pos(&mut self, pos: f32) {
        self.strike_pos = pos.clamp(0.0, 1.0);
    }

    /// 公共物理建模接口/参数。
    pub fn set_hl_scales(
        &mut self,
        decay_scale: f32,
        pitch_drop_scale: f32,
        stick_scale: f32,
        rim_scale: f32,
        cavity_scale: f32,
        drive_scale: f32,
    ) {
        self.decay_scale = decay_scale.clamp(0.45, 2.0);
        self.pitch_drop_scale = pitch_drop_scale.clamp(0.25, 2.2);
        self.stick_scale = stick_scale.clamp(0.25, 2.2);
        self.rim_scale = rim_scale.clamp(0.30, 2.2);
        self.cavity_scale = cavity_scale.clamp(0.30, 2.2);
        self.drive_scale = drive_scale.clamp(0.35, 2.0);
    }

    /// 触发一次击鼓；自动将输入 MIDI 音高柔和映射到该鼓的自然物理音域，并用奇偶手交替引入两杖自然微差。
    pub fn strike(&mut self, freq_hz: f32, velocity: f32) {
        self.strike_counter = self.strike_counter.wrapping_add(1);
        // 寻找空闲声部或最早触发的声部（避免连续滚奏断尾）
        let slot = self
            .voices
            .iter()
            .position(|v| !v.active)
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, v)| v.age)
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });

        // 将 MIDI 音高柔和折算到鼓面张力合理范围，同时保留不同音高的鼓心/鼓边/高低温差
        let f0 = if freq_hz.is_finite() && freq_hz > 20.0 {
            // 如果外部直接传的是鼓的自然音域，直接使用；若传的是常规钢琴中音区（如 C4=261Hz），平滑映射到本鼓音域
            let ratio = freq_hz / 261.625_55;
            let mapped = self.params.nominal_f0 * libm::powf(ratio.clamp(0.25, 4.0), 0.35);
            mapped.clamp(self.params.min_f0, self.params.max_f0)
        } else {
            self.params.nominal_f0
        };

        // 左右杖交替 + 确定性轮循微扰（消除连续滚奏机关枪效应）
        let rr_hash = self
            .strike_counter
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let rr_a = (((rr_hash >> 32) & 0xFFFF) as f32 / 32768.0) - 1.0;
        let rr_b = (((rr_hash >> 48) & 0xFFFF) as f32 / 32768.0) - 1.0;
        let hand_offset = if self.strike_counter & 1 == 0 {
            0.075 + 0.045 * rr_a
        } else {
            -0.075 + 0.045 * rr_a
        };
        let f0 = (f0 * (1.0 + 0.011 * rr_b)).clamp(self.params.min_f0, self.params.max_f0);
        // 高音键略偏向鼓边，低音键略偏向鼓心
        let pitch_pos_bias =
            ((f0 - self.params.nominal_f0) / self.params.nominal_f0).clamp(-0.25, 0.30) * 0.45;
        let eff_pos = (self.strike_pos + hand_offset + pitch_pos_bias).clamp(0.0, 1.0);

        self.voices[slot].strike(
            self.sr,
            f0,
            velocity,
            eff_pos,
            &self.params,
            self.decay_scale,
            self.pitch_drop_scale,
            self.stick_scale,
            self.rim_scale,
            self.cavity_scale,
            self.strike_counter,
        );
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn tick(&mut self) -> f32 {
        let mut sum = 0.0_f32;
        for v in &mut self.voices {
            sum += v.tick(self.sr);
        }
        // 皮膜暖化低通 + 去直流高通
        self.lp_state += self.params.out_lp_alpha * (sum - self.lp_state);
        let hp = self.hp_r * (self.hp_state + self.lp_state - self.hp_prev_x);
        self.hp_prev_x = self.lp_state;
        self.hp_state = hp;
        // 严格线性余量软限幅（防止连击叠加削波）
        libm::tanhf(hp * self.params.output_drive * self.drive_scale) * 0.92
    }
}

/// 唐代羯鼓（P0）：细腰双面漆木鼓，两竹杖击打，音色紧致透亮、张力滑音鲜明，擅长高速催拍滚奏。
#[derive(Clone)]
pub struct CoupledTangJieguEngine {
    inner: CoupledMembranophoneEngine,
}

impl CoupledTangJieguEngine {
    /// 公共物理建模接口/参数。
    #[must_use]
    pub fn new(sr: f32) -> Self {
        let params = MembranophoneParams {
            nominal_f0: 205.0,
            min_f0: 155.0,
            max_f0: 290.0,
            cavity_ratio: 0.86,
            cavity_gain: 0.508,
            base_decay_s: 0.240,
            hi_damp_exp: 0.86,
            pitch_drop_semi: 2.35,
            pitch_drop_tau_s: 0.022,
            stick_ms: 2.4,
            stick_bright: 0.92,
            stick_gain: 1.28,
            rim_gain: 1.35,
            default_strike_pos: 0.38,
            out_lp_alpha: 0.88,
            out_hp_hz: 68.0,
            output_drive: 0.78,
        };
        Self {
            inner: CoupledMembranophoneEngine::new(sr, params),
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        self.inner.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn set_strike_pos(&mut self, pos: f32) {
        self.inner.set_strike_pos(pos);
    }

    /// 公共物理建模接口/参数。
    pub fn set_hl_scales(&mut self, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) {
        self.inner.set_hl_scales(a, b, c, d, e, f);
    }

    /// 公共物理建模接口/参数。
    pub fn strike(&mut self, freq_hz: f32, velocity: f32) {
        self.inner.strike(freq_hz, velocity);
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn tick(&mut self) -> f32 {
        self.inner.tick()
    }
}

/// 唐代毛员鼓（P1）：大型深腔双面腰鼓，低沉浑厚、腔体共鸣饱满。
#[derive(Clone)]
pub struct CoupledTangMaoyuanguEngine {
    inner: CoupledMembranophoneEngine,
}

impl CoupledTangMaoyuanguEngine {
    /// 公共物理建模接口/参数。
    #[must_use]
    pub fn new(sr: f32) -> Self {
        let params = MembranophoneParams {
            nominal_f0: 96.0,
            min_f0: 72.0,
            max_f0: 145.0,
            cavity_ratio: 0.78,
            cavity_gain: 0.771,
            base_decay_s: 0.439,
            hi_damp_exp: 1.38,
            pitch_drop_semi: 1.648,
            pitch_drop_tau_s: 0.038,
            stick_ms: 3.2,
            stick_bright: 0.42,
            stick_gain: 0.497,
            rim_gain: 0.454,
            default_strike_pos: 0.18,
            out_lp_alpha: 0.36,
            out_hp_hz: 36.0,
            output_drive: 0.679,
        };
        Self {
            inner: CoupledMembranophoneEngine::new(sr, params),
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        self.inner.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn set_strike_pos(&mut self, pos: f32) {
        self.inner.set_strike_pos(pos);
    }

    /// 公共物理建模接口/参数。
    pub fn set_hl_scales(&mut self, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) {
        self.inner.set_hl_scales(a, b, c, d, e, f);
    }

    /// 公共物理建模接口/参数。
    pub fn strike(&mut self, freq_hz: f32, velocity: f32) {
        self.inner.strike(freq_hz, velocity);
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn tick(&mut self) -> f32 {
        self.inner.tick()
    }
}

/// 唐代都昙鼓（P1）：小细腰鼓（形制小于羯鼓与答腊鼓），音色高挑干脆、收尾利落。
#[derive(Clone)]
pub struct CoupledTangDutanguEngine {
    inner: CoupledMembranophoneEngine,
}

impl CoupledTangDutanguEngine {
    /// 公共物理建模接口/参数。
    #[must_use]
    pub fn new(sr: f32) -> Self {
        let params = MembranophoneParams {
            nominal_f0: 268.0,
            min_f0: 215.0,
            max_f0: 360.0,
            cavity_ratio: 0.89,
            cavity_gain: 0.42,
            base_decay_s: 0.17,
            hi_damp_exp: 1.05,
            pitch_drop_semi: 2.4,
            pitch_drop_tau_s: 0.018,
            stick_ms: 1.5,
            stick_bright: 0.84,
            stick_gain: 0.96,
            rim_gain: 0.92,
            default_strike_pos: 0.42,
            out_lp_alpha: 0.68,
            out_hp_hz: 85.0,
            output_drive: 1.32,
        };
        Self {
            inner: CoupledMembranophoneEngine::new(sr, params),
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        self.inner.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn set_strike_pos(&mut self, pos: f32) {
        self.inner.set_strike_pos(pos);
    }

    /// 公共物理建模接口/参数。
    pub fn set_hl_scales(&mut self, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) {
        self.inner.set_hl_scales(a, b, c, d, e, f);
    }

    /// 公共物理建模接口/参数。
    pub fn strike(&mut self, freq_hz: f32, velocity: f32) {
        self.inner.strike(freq_hz, velocity);
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn tick(&mut self) -> f32 {
        self.inner.tick()
    }
}

/// 唐代答腊鼓（P1）：扁圆阔面龟兹鼓，中低频开放拍击感强、皮膜泛音丰富。
#[derive(Clone)]
pub struct CoupledTangDalaguEngine {
    inner: CoupledMembranophoneEngine,
}

impl CoupledTangDalaguEngine {
    /// 公共物理建模接口/参数。
    #[must_use]
    pub fn new(sr: f32) -> Self {
        let params = MembranophoneParams {
            nominal_f0: 148.0,
            min_f0: 112.0,
            max_f0: 210.0,
            cavity_ratio: 0.92,
            cavity_gain: 0.562,
            base_decay_s: 0.340,
            hi_damp_exp: 1.02,
            pitch_drop_semi: 1.454,
            pitch_drop_tau_s: 0.028,
            stick_ms: 2.3,
            stick_bright: 0.68,
            stick_gain: 0.706,
            rim_gain: 1.203,
            default_strike_pos: 0.48,
            out_lp_alpha: 0.56,
            out_hp_hz: 52.0,
            output_drive: 0.988,
        };
        Self {
            inner: CoupledMembranophoneEngine::new(sr, params),
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        self.inner.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn set_strike_pos(&mut self, pos: f32) {
        self.inner.set_strike_pos(pos);
    }

    /// 公共物理建模接口/参数。
    pub fn set_hl_scales(&mut self, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) {
        self.inner.set_hl_scales(a, b, c, d, e, f);
    }

    /// 公共物理建模接口/参数。
    pub fn strike(&mut self, freq_hz: f32, velocity: f32) {
        self.inner.strike(freq_hz, velocity);
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn tick(&mut self) -> f32 {
        self.inner.tick()
    }
}

/// 唐代鸡娄鼓（P1）：腋夹小高音鼓，短促紧绷、颗粒感锋利。
#[derive(Clone)]
pub struct CoupledTangJilouguEngine {
    inner: CoupledMembranophoneEngine,
}

impl CoupledTangJilouguEngine {
    /// 公共物理建模接口/参数。
    #[must_use]
    pub fn new(sr: f32) -> Self {
        let params = MembranophoneParams {
            nominal_f0: 332.0,
            min_f0: 270.0,
            max_f0: 440.0,
            cavity_ratio: 0.91,
            cavity_gain: 0.34,
            base_decay_s: 0.13,
            hi_damp_exp: 0.96,
            pitch_drop_semi: 2.8,
            pitch_drop_tau_s: 0.015,
            stick_ms: 1.3,
            stick_bright: 0.88,
            stick_gain: 1.02,
            rim_gain: 0.95,
            default_strike_pos: 0.45,
            out_lp_alpha: 0.72,
            out_hp_hz: 110.0,
            output_drive: 1.36,
        };
        Self {
            inner: CoupledMembranophoneEngine::new(sr, params),
        }
    }

    /// 公共物理建模接口/参数。
    pub fn reset(&mut self) {
        self.inner.reset();
    }

    /// 公共物理建模接口/参数。
    pub fn set_strike_pos(&mut self, pos: f32) {
        self.inner.set_strike_pos(pos);
    }

    /// 公共物理建模接口/参数。
    pub fn set_hl_scales(&mut self, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) {
        self.inner.set_hl_scales(a, b, c, d, e, f);
    }

    /// 公共物理建模接口/参数。
    pub fn strike(&mut self, freq_hz: f32, velocity: f32) {
        self.inner.strike(freq_hz, velocity);
    }

    /// 公共物理建模接口/参数。
    #[inline]
    pub fn tick(&mut self) -> f32 {
        self.inner.tick()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tang_five_drums_render_clean_distinct_headroom() {
        let sr = 48_000.0;
        let mut jiegu = CoupledTangJieguEngine::new(sr);
        let mut maoyuangu = CoupledTangMaoyuanguEngine::new(sr);
        let mut dutangu = CoupledTangDutanguEngine::new(sr);
        let mut dalagu = CoupledTangDalaguEngine::new(sr);
        let mut jilougu = CoupledTangJilouguEngine::new(sr);

        jiegu.strike(205.0, 0.92);
        maoyuangu.strike(96.0, 0.92);
        dutangu.strike(268.0, 0.92);
        dalagu.strike(148.0, 0.92);
        jilougu.strike(332.0, 0.92);

        let mut pks = [0.0_f32; 5];
        for _ in 0..24_000 {
            let s = [
                jiegu.tick(),
                maoyuangu.tick(),
                dutangu.tick(),
                dalagu.tick(),
                jilougu.tick(),
            ];
            for i in 0..5 {
                assert!(s[i].is_finite());
                pks[i] = pks[i].max(s[i].abs());
            }
        }
        for (i, pk) in pks.iter().enumerate() {
            assert!(*pk > 0.08 && *pk < 0.93, "drum {i} peak out of range: {pk}");
        }
    }
}
