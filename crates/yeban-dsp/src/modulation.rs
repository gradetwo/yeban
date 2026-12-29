//! 调制类时间效果：合唱（chorus）、镶边（flanger）与颤音（vibrato）。

use crate::math::flush_denormal;
use crate::smoothing::ParamSmoother;
/// 延迟线容量上限（帧）。40 ms @ 192 kHz = 7680 帧，留 512 帧余量。
pub const MAX_DELAY_SAMPLES: usize = 8192;

/// 最大基延迟（ms）。与 [`MAX_DEPTH_MS`] 相加不超过 40 ms。
pub const MAX_DELAY_MS: f32 = 30.0;

/// 最大调制深度（ms）。
pub const MAX_DEPTH_MS: f32 = 10.0;

/// 最大 LFO 速率（Hz）。
pub const MAX_RATE_HZ: f32 = 20.0;

/// 三种调制效果的族。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModulationKind {
    /// 合唱：较长的基延迟、较浅的反馈、干湿混合。
    Chorus,
    /// 镶边：短基延迟、较强反馈，梳状峰谷更明显。
    Flanger,
    /// 颤音：全湿，只调频率不混干声。
    Vibrato,
    /// 人声微移调加厚器（Eventide MicroShift 风格）：左/右声道反向 ±音分恒定移调 + Haas 短延迟，不发飘。
    MicroPitch,
}

impl ModulationKind {
    /// 设备参数名的族前缀（小写）。
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Chorus => "chorus_",
            Self::Flanger => "flanger_",
            Self::Vibrato => "vibrato_",
            Self::MicroPitch => "micropitch_",
        }
    }
}

/// 一件调制效果的参数（`Copy`，构造期投影出来的纯数据）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModulationParams {
    /// 族。
    pub kind: ModulationKind,
    /// LFO 速率（Hz）。
    pub rate_hz: f32,
    /// 调制深度（ms）。
    pub depth_ms: f32,
    /// 基延迟（ms）。
    pub delay_ms: f32,
    /// 反馈量（−0.9..=0.9；负值反相）。
    pub feedback: f32,
    /// 干湿比（0 = 干，1 = 湿）。
    pub mix: f32,
    /// 右声道 LFO 相对左声道的相位偏移（0..=1 个周期）。
    pub stereo_phase: f32,
    /// 输出增益（dB，−24..=24，缺省 0）：最终干湿混合后的电平微调。
    pub output_db: f32,
    /// 输出硬上限（dBFS，−24..=0，缺省 0）：最终输出按 ±ceiling 限幅。
    pub ceiling_db: f32,
}

impl ModulationParams {
    /// 某一族的舞台默认值（未写旋钮时用这一份）。
    #[must_use]
    pub const fn for_kind(kind: ModulationKind) -> Self {
        match kind {
            ModulationKind::Chorus => Self {
                kind,
                rate_hz: 0.5,
                depth_ms: 8.0,
                delay_ms: 15.0,
                feedback: 0.0,
                mix: 0.4,
                stereo_phase: 0.5,
                output_db: 0.0,
                ceiling_db: 0.0,
            },
            ModulationKind::Flanger => Self {
                kind,
                rate_hz: 0.3,
                depth_ms: 4.0,
                delay_ms: 1.0,
                feedback: 0.4,
                mix: 0.5,
                stereo_phase: 0.0,
                output_db: 0.0,
                ceiling_db: 0.0,
            },
            ModulationKind::Vibrato => Self {
                kind,
                rate_hz: 5.0,
                depth_ms: 0.7,
                delay_ms: 3.0,
                feedback: 0.0,
                mix: 1.0,
                stereo_phase: 0.0,
                output_db: 0.0,
                ceiling_db: 0.0,
            },
            ModulationKind::MicroPitch => Self {
                kind,
                rate_hz: 0.0,
                depth_ms: 9.0, // 微移调音分数（±9 cents）
                delay_ms: 11.0,
                feedback: 0.0,
                mix: 0.35,
                stereo_phase: 1.0,
                output_db: 0.0,
                ceiling_db: 0.0,
            },
        }
    }

    /// 把非有限值与越界值钳到有定义的域（离线/实时同口径）。
    #[must_use]
    pub fn sanitised(self) -> Self {
        Self {
            kind: self.kind,
            rate_hz: sanitise(self.rate_hz, 0.0, MAX_RATE_HZ),
            depth_ms: if matches!(self.kind, ModulationKind::MicroPitch) {
                sanitise(self.depth_ms, 0.0, 50.0)
            } else {
                sanitise(self.depth_ms, 0.0, MAX_DEPTH_MS)
            },
            delay_ms: sanitise(self.delay_ms, 0.0, MAX_DELAY_MS),
            feedback: sanitise(self.feedback, -0.9, 0.9),
            mix: sanitise(self.mix, 0.0, 1.0),
            stereo_phase: sanitise(self.stereo_phase, 0.0, 1.0),
            output_db: sanitise(self.output_db, -24.0, 24.0),
            ceiling_db: sanitise(self.ceiling_db, -24.0, 0.0),
        }
    }

    /// 最终输出增益与硬上限线性值（`output_db` / `ceiling_db`）。
    #[must_use]
    pub fn output_gain_and_ceiling(self) -> (f32, f32) {
        let s = self.sanitised();
        (
            libm::powf(10.0, s.output_db * 0.05),
            libm::powf(10.0, s.ceiling_db * 0.05),
        )
    }

    /// 本件是否会产生可听变化（`mix = 0` 时器件不推进）。
    #[must_use]
    pub fn is_active(self) -> bool {
        self.sanitised().mix > 0.0
    }
}

impl Default for ModulationParams {
    fn default() -> Self {
        Self::for_kind(ModulationKind::Chorus)
    }
}

fn sanitise(value: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        min
    }
}

/// 调制效果的运行态。延迟线容量固定，`set_sample_rate` 不分配。
#[derive(Clone, Debug)]
pub struct Modulation {
    sample_rate: f32,
    params: ModulationParams,
    left: Vec<f32>,
    right: Vec<f32>,
    write: usize,
    phase: f32,
    mp_phase_l: f32,
    mp_phase_r: f32,
    mp_hpf_l: f32,
    mp_hpf_r: f32,
    /// MicroPitch 缓存系数（`set_sample_rate` / `set_params` 更新，免每块 `powf`/`expf`）。
    mp_win_samples: f32,
    mp_inc_l: f32,
    mp_inc_r: f32,
    mp_hpf_a: f32,
    out_gain: f32,
    ceiling: f32,
    mix_smooth: ParamSmoother,
    out_gain_smooth: ParamSmoother,
    params_primed: bool,
    idle_silent: bool,
}

impl Modulation {
    /// 按固定容量建一条延迟线；`sample_rate` 只影响延迟帧换算。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            sample_rate: if sample_rate.is_finite() && sample_rate > 0.0 {
                sample_rate
            } else {
                crate::DEFAULT_SAMPLE_RATE_F32
            },
            params: ModulationParams::default(),
            left: vec![0.0; MAX_DELAY_SAMPLES],
            right: vec![0.0; MAX_DELAY_SAMPLES],
            write: 0,
            phase: 0.0,
            mp_phase_l: 0.0,
            mp_phase_r: 0.25,
            mp_hpf_l: 0.0,
            mp_hpf_r: 0.0,
            mp_win_samples: 0.0,
            mp_inc_l: 0.0,
            mp_inc_r: 0.0,
            mp_hpf_a: 0.0,
            out_gain: 1.0,
            ceiling: 1.0,
            mix_smooth: ParamSmoother::const_with_value(ModulationParams::default().mix),
            out_gain_smooth: ParamSmoother::const_with_value(1.0),
            params_primed: false,
            idle_silent: true,
        };
        s.mix_smooth.set_sample_rate(s.sample_rate);
        s.out_gain_smooth.set_sample_rate(s.sample_rate);
        s.update_micropitch_coeffs();
        s
    }

    fn update_micropitch_coeffs(&mut self) {
        let sr = self.sample_rate;
        let win_samples = (0.032 * sr).clamp(256.0, 3072.0);
        let cents = self.params.depth_ms.clamp(0.0, 50.0);
        let ratio_up = libm::powf(2.0, cents / 1200.0);
        let ratio_dn = libm::powf(2.0, -cents / 1200.0);
        self.mp_win_samples = win_samples;
        self.mp_inc_l = (1.0 - ratio_dn) / win_samples;
        self.mp_inc_r = (ratio_up - 1.0) / win_samples;
        self.mp_hpf_a = libm::expf(-core::f32::consts::TAU * 200.0 / sr);
    }

    /// 改采样率（只写标量，不重分配；调用点负责是否在实时线程调用）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        if sample_rate.is_finite() && sample_rate > 0.0 {
            self.sample_rate = sample_rate;
            self.mix_smooth.set_sample_rate(sample_rate);
            self.out_gain_smooth.set_sample_rate(sample_rate);
            self.update_micropitch_coeffs();
        }
    }

    /// 写参数（`sanitised` 后再存）。
    pub fn set_params(&mut self, params: ModulationParams) {
        let next = params.sanitised();
        let depth_changed = next.depth_ms != self.params.depth_ms;
        let out_changed = next.output_db.to_bits() != self.params.output_db.to_bits();
        let ceil_changed = next.ceiling_db.to_bits() != self.params.ceiling_db.to_bits();
        self.params = next;
        if depth_changed {
            self.update_micropitch_coeffs();
        }
        if out_changed {
            self.out_gain = if next.output_db == 0.0 {
                1.0
            } else {
                libm::powf(10.0, next.output_db * 0.05)
            };
        }
        if ceil_changed {
            self.ceiling = if next.ceiling_db == 0.0 {
                1.0
            } else {
                libm::powf(10.0, next.ceiling_db * 0.05)
            };
        }
        if !self.params_primed {
            self.mix_smooth.snap_to(next.mix);
            self.out_gain_smooth.snap_to(self.out_gain);
        } else {
            self.mix_smooth.set_target(next.mix);
            self.out_gain_smooth.set_target(self.out_gain);
        }
    }

    /// 读当前参数。
    #[must_use]
    pub fn params(&self) -> ModulationParams {
        self.params
    }

    /// 清空延迟线与 LFO 相位（换主人时用，零分配）。
    pub fn reset(&mut self) {
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.write = 0;
        self.phase = 0.0;
        self.mp_phase_l = 0.0;
        self.mp_phase_r = 0.25;
        self.mp_hpf_l = 0.0;
        self.mp_hpf_r = 0.0;
        self.params_primed = false;
        self.mix_smooth.snap_to(self.params.mix);
        self.out_gain_smooth.snap_to(self.out_gain);
        self.idle_silent = true;
    }

    /// 本件是否会产生可听变化。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.params.is_active()
            || !self.mix_smooth.is_settled()
            || !self.out_gain_smooth.is_settled()
    }

    /// 单声道：只推进左线。
    pub fn process_mono(&mut self, buffer: &mut [f32]) {
        if !self.is_active() {
            return;
        }
        let frames = buffer.len();
        if frames == 0 {
            return;
        }
        if matches!(self.params.kind, ModulationKind::MicroPitch) {
            let mut scratch = [0.0f32; 256];
            let mut off = 0;
            while off < frames {
                let n = scratch.len().min(frames - off);
                scratch[..n].copy_from_slice(&buffer[off..off + n]);
                self.process_micropitch_stereo(&mut buffer[off..off + n], &mut scratch[..n]);
                for i in 0..n {
                    buffer[off + i] = 0.5 * (buffer[off + i] + scratch[i]);
                }
                off += n;
            }
            return;
        }
        let inc = self.phase_increment();
        let input_silent = buffer.iter().all(|&s| s.to_bits() == 0);
        if self.idle_silent && input_silent {
            self.write = (self.write + frames) & (MAX_DELAY_SAMPLES - 1);
            if inc != 0.0 {
                self.phase = (self.phase + inc * frames as f32).rem_euclid(core::f32::consts::TAU);
            }
            return;
        }
        if !input_silent {
            self.idle_silent = false;
        }
        let mut phase = self.phase;
        let delay = self.delay_frames();
        let depth = self.depth_frames();
        let kind = self.params.kind;
        let feedback = match kind {
            ModulationKind::Vibrato => 0.0,
            ModulationKind::Chorus => self.params.feedback.clamp(-0.35, 0.35),
            ModulationKind::Flanger | ModulationKind::MicroPitch => self.params.feedback,
        };
        self.params_primed = true;
        let settled = self.mix_smooth.is_settled() && self.out_gain_smooth.is_settled();
        let (dry, mix) = if matches!(kind, ModulationKind::Vibrato) && self.params.mix >= 0.99 {
            (0.0, 1.0)
        } else if matches!(kind, ModulationKind::Chorus) {
            let a = self.params.mix * core::f32::consts::FRAC_PI_2;
            (libm::cosf(a), libm::sinf(a))
        } else {
            (1.0 - self.params.mix, self.params.mix)
        };
        let out_gain = self.out_gain;
        let ceiling = self.ceiling;
        let (mut sin_p, mut cos_p) = libm::sincos(f64::from(phase));
        let (sin_inc, cos_inc) = libm::sincos(f64::from(inc));
        let max = (MAX_DELAY_SAMPLES - 3) as f32;
        let mut write = self.write;
        for sample in buffer.iter_mut() {
            let wet = match kind {
                ModulationKind::Chorus => {
                    let tap_a = read_with_sin(&self.left, write, sin_p as f32, delay, depth, max);
                    let tap_b =
                        read_with_sin(&self.left, write, cos_p as f32, delay, depth * 0.85, max);
                    0.5 * (tap_a + tap_b)
                }
                ModulationKind::Flanger => {
                    let tri = triangle_lfo(phase);
                    read_with_sin(&self.left, write, 0.5 + 0.5 * tri, delay, depth, max)
                }
                ModulationKind::Vibrato | ModulationKind::MicroPitch => {
                    read_with_sin(&self.left, write, sin_p as f32, delay, depth, max)
                }
            };
            let input = *sample;
            let fb = input + wet * feedback;
            self.left[write] = flush_denormal(fb);
            write = (write + 1) & (MAX_DELAY_SAMPLES - 1);
            let (d, m, og) = if settled {
                (dry, mix, out_gain)
            } else {
                let raw_m = self.mix_smooth.process();
                let (d_s, m_s) = if matches!(kind, ModulationKind::Vibrato) && raw_m >= 0.99 {
                    (0.0, 1.0)
                } else if matches!(kind, ModulationKind::Chorus) {
                    let a = raw_m * core::f32::consts::FRAC_PI_2;
                    (libm::cosf(a), libm::sinf(a))
                } else {
                    (1.0 - raw_m, raw_m)
                };
                (d_s, m_s, self.out_gain_smooth.process())
            };
            *sample = ((input * d + wet * m) * og).clamp(-ceiling, ceiling);
            let next_sin = sin_p * cos_inc + cos_p * sin_inc;
            let next_cos = cos_p * cos_inc - sin_p * sin_inc;
            sin_p = next_sin;
            cos_p = next_cos;
            phase = advance(phase, inc);
        }
        self.write = write;
        self.phase = phase;
    }

    /// 立体声：左右各一条线、一次推进；右线相位带偏移。
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        if !self.is_active() {
            return;
        }
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        if matches!(self.params.kind, ModulationKind::MicroPitch) {
            self.process_micropitch_stereo(&mut left[..frames], &mut right[..frames]);
            return;
        }
        let inc = self.phase_increment();
        let input_silent = left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0);
        if self.idle_silent && input_silent {
            self.write = (self.write + frames) & (MAX_DELAY_SAMPLES - 1);
            if inc != 0.0 {
                self.phase = (self.phase + inc * frames as f32).rem_euclid(core::f32::consts::TAU);
            }
            return;
        }
        if !input_silent {
            self.idle_silent = false;
        }
        let mut phase = self.phase;
        let delay = self.delay_frames();
        let depth = self.depth_frames();
        let kind = self.params.kind;
        let feedback = match kind {
            ModulationKind::Vibrato => 0.0,
            ModulationKind::Chorus => self.params.feedback.clamp(-0.35, 0.35),
            ModulationKind::Flanger | ModulationKind::MicroPitch => self.params.feedback,
        };
        self.params_primed = true;
        let settled = self.mix_smooth.is_settled() && self.out_gain_smooth.is_settled();
        let (dry, mix) = if matches!(kind, ModulationKind::Vibrato) && self.params.mix >= 0.99 {
            (0.0, 1.0)
        } else if matches!(kind, ModulationKind::Chorus) {
            let a = self.params.mix * core::f32::consts::FRAC_PI_2;
            (libm::cosf(a), libm::sinf(a))
        } else {
            (1.0 - self.params.mix, self.params.mix)
        };
        let out_gain = self.out_gain;
        let ceiling = self.ceiling;
        let right_offset = self.params.stereo_phase * core::f32::consts::TAU;
        let (mut sin_p, mut cos_p) = libm::sincos(f64::from(phase));
        let (sin_inc, cos_inc) = libm::sincos(f64::from(inc));
        let (sin_off, cos_off) = libm::sincos(f64::from(right_offset));
        let max = (MAX_DELAY_SAMPLES - 3) as f32;
        let mut write = self.write;
        for (l_slot, r_slot) in left[..frames].iter_mut().zip(&mut right[..frames]) {
            let sin_l = sin_p as f32;
            let cos_l = cos_p as f32;
            let sin_r = (sin_p * cos_off + cos_p * sin_off) as f32;
            let cos_r = (cos_p * cos_off - sin_p * sin_off) as f32;
            let (wet_l, wet_r) = match kind {
                ModulationKind::Chorus => {
                    let l_a = read_with_sin(&self.left, write, sin_l, delay, depth, max);
                    let l_b = read_with_sin(&self.left, write, cos_l, delay, depth * 0.85, max);
                    let r_a = read_with_sin(&self.right, write, sin_r, delay, depth, max);
                    let r_b = read_with_sin(&self.right, write, -cos_r, delay, depth * 0.85, max);
                    (0.5 * (l_a + l_b), 0.5 * (r_a + r_b))
                }
                ModulationKind::Flanger => {
                    let tri_l = triangle_lfo(phase);
                    let tri_r = triangle_lfo(advance(phase, right_offset));
                    (
                        read_with_sin(&self.left, write, 0.5 + 0.5 * tri_l, delay, depth, max),
                        read_with_sin(&self.right, write, 0.5 + 0.5 * tri_r, delay, depth, max),
                    )
                }
                ModulationKind::Vibrato | ModulationKind::MicroPitch => (
                    read_with_sin(&self.left, write, sin_l, delay, depth, max),
                    read_with_sin(&self.right, write, sin_r, delay, depth, max),
                ),
            };
            let in_l = *l_slot;
            let in_r = *r_slot;
            let fb_l = in_l + wet_l * feedback;
            let fb_r = in_r + wet_r * feedback;
            self.left[write] = flush_denormal(fb_l);
            self.right[write] = flush_denormal(fb_r);
            write = (write + 1) & (MAX_DELAY_SAMPLES - 1);
            let (d, m, og) = if settled {
                (dry, mix, out_gain)
            } else {
                let raw_m = self.mix_smooth.process();
                let (d_s, m_s) = if matches!(kind, ModulationKind::Vibrato) && raw_m >= 0.99 {
                    (0.0, 1.0)
                } else if matches!(kind, ModulationKind::Chorus) {
                    let a = raw_m * core::f32::consts::FRAC_PI_2;
                    (libm::cosf(a), libm::sinf(a))
                } else {
                    (1.0 - raw_m, raw_m)
                };
                (d_s, m_s, self.out_gain_smooth.process())
            };
            *l_slot = ((in_l * d + wet_l * m) * og).clamp(-ceiling, ceiling);
            *r_slot = ((in_r * d + wet_r * m) * og).clamp(-ceiling, ceiling);
            let next_sin = sin_p * cos_inc + cos_p * sin_inc;
            let next_cos = cos_p * cos_inc - sin_p * sin_inc;
            sin_p = next_sin;
            cos_p = next_cos;
            phase = advance(phase, inc);
        }
        self.write = write;
        self.phase = phase;
    }

    /// Eventide MicroShift 风格立体声微移调加厚：双窗 Hann 交叉淡化移调（左 -cents / 右 +cents）
    /// + 非对称 Haas 短延迟 + 200 Hz 湿声一阶高通，零 LFO 晃动感、实时零分配。
    fn process_micropitch_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len();
        let input_silent =
            left.iter().all(|&s| s.to_bits() == 0) && right.iter().all(|&s| s.to_bits() == 0);
        if self.idle_silent && input_silent {
            self.write = (self.write + frames) & (MAX_DELAY_SAMPLES - 1);
            return;
        }
        if !input_silent {
            self.idle_silent = false;
        }
        let sr = self.sample_rate;
        let win_samples = self.mp_win_samples;
        // 向下移调：读取延迟随时间增大（相位正向递增）
        let inc_l = self.mp_inc_l;
        // 向上移调：读取延迟随时间减小（相位负向递减，取模回到 [0, 1)）
        let inc_r = self.mp_inc_r;
        let base_l = (self.params.delay_ms * 0.001 * sr).clamp(1.0, 2000.0);
        let base_r = ((self.params.delay_ms + 7.5 * self.params.stereo_phase) * 0.001 * sr)
            .clamp(1.0, 2500.0);
        let max_d = (MAX_DELAY_SAMPLES - 3) as f32;
        let hpf_a = self.mp_hpf_a;
        let one_minus_hpf_a = 1.0 - hpf_a;
        self.params_primed = true;
        let settled = self.mix_smooth.is_settled() && self.out_gain_smooth.is_settled();
        let mix_angle = self.params.mix * core::f32::consts::FRAC_PI_2;
        let mix = libm::sinf(mix_angle);
        let dry = libm::cosf(mix_angle);
        let out_gain = self.out_gain;
        let ceiling = self.ceiling;
        let fb = self.params.feedback.clamp(-0.5, 0.5);

        let mut write = self.write;
        let mut ph_l = self.mp_phase_l;
        let mut ph_r = self.mp_phase_r;
        let mut hpf_l = self.mp_hpf_l;
        let mut hpf_r = self.mp_hpf_r;

        // f64 正交旋转递推替代逐样本 `libm::cosf(TAU * ph)`（每块仅初始化一次 sincos）
        let tau = core::f64::consts::TAU;
        let (mut sin_l, mut cos_l) = libm::sincos(tau * f64::from(ph_l));
        let (sin_inc_l, cos_inc_l) = libm::sincos(tau * f64::from(inc_l));
        let (mut sin_r, mut cos_r) = libm::sincos(tau * f64::from(ph_r));
        let (sin_inc_r, cos_inc_r) = libm::sincos(-tau * f64::from(inc_r));

        let rate_hz = if self.params.rate_hz.is_finite() && self.params.rate_hz > 0.0 {
            self.params.rate_hz
        } else {
            0.0
        };
        let mod_depth_samples = if rate_hz > 0.0 {
            0.35 * 0.001 * sr
        } else {
            0.0
        };
        let mut lfo_phase = self.phase;
        let lfo_inc = rate_hz * core::f32::consts::TAU / sr;
        let (mut mod_sin, mut mod_cos) = if rate_hz > 0.0 {
            libm::sincos(f64::from(lfo_phase))
        } else {
            (0.0, 1.0)
        };
        let (mod_sin_inc, mod_cos_inc) = if rate_hz > 0.0 {
            libm::sincos(f64::from(lfo_inc))
        } else {
            (0.0, 1.0)
        };

        for (l_slot, r_slot) in left.iter_mut().zip(right.iter_mut()) {
            let in_l = *l_slot;
            let in_r = *r_slot;
            let lfo_offset = mod_depth_samples * mod_sin as f32;

            // 左声道双窗 Hann 移调（-cents）
            let p_l1 = ph_l;
            let p_l2 = if ph_l >= 0.5 { ph_l - 0.5 } else { ph_l + 0.5 };
            // 等功率双窗交叉淡化（w1^2 + w2^2 = 1），消除 16 ms 不相关双窗的 -3 dB 中点凹陷
            let h_l = (0.5 - 0.5 * cos_l as f32).clamp(0.0, 1.0);
            let w_l1 = libm::sqrtf(h_l);
            let w_l2 = libm::sqrtf(1.0 - h_l);
            let d_l1 = (base_l + p_l1 * win_samples + lfo_offset).clamp(1.0, max_d);
            let d_l2 = (base_l + p_l2 * win_samples + lfo_offset).clamp(1.0, max_d);
            let raw_l = read_hermite(&self.left, write, d_l1) * w_l1
                + read_hermite(&self.left, write, d_l2) * w_l2;

            // 右声道双窗 Hann 移调（+cents）
            let p_r1 = ph_r;
            let p_r2 = if ph_r >= 0.5 { ph_r - 0.5 } else { ph_r + 0.5 };
            let h_r = (0.5 - 0.5 * cos_r as f32).clamp(0.0, 1.0);
            let w_r1 = libm::sqrtf(h_r);
            let w_r2 = libm::sqrtf(1.0 - h_r);
            let d_r1 = (base_r + p_r1 * win_samples - lfo_offset).clamp(1.0, max_d);
            let d_r2 = (base_r + p_r2 * win_samples - lfo_offset).clamp(1.0, max_d);
            let raw_r = read_hermite(&self.right, write, d_r1) * w_r1
                + read_hermite(&self.right, write, d_r2) * w_r2;

            // 湿声 200 Hz 一阶高通，防止低频叠糊
            hpf_l = flush_denormal(hpf_a * hpf_l + one_minus_hpf_a * raw_l);
            hpf_r = flush_denormal(hpf_a * hpf_r + one_minus_hpf_a * raw_r);
            let wet_l = raw_l - hpf_l;
            let wet_r = raw_r - hpf_r;

            self.left[write] = flush_denormal(in_l + wet_l * fb);
            self.right[write] = flush_denormal(in_r + wet_r * fb);
            write = (write + 1) & (MAX_DELAY_SAMPLES - 1);

            let (d, m, og) = if settled {
                (dry, mix, out_gain)
            } else {
                let a = self.mix_smooth.process() * core::f32::consts::FRAC_PI_2;
                (libm::cosf(a), libm::sinf(a), self.out_gain_smooth.process())
            };
            *l_slot = ((in_l * d + wet_l * m) * og).clamp(-ceiling, ceiling);
            *r_slot = ((in_r * d + wet_r * m) * og).clamp(-ceiling, ceiling);

            ph_l += inc_l;
            if ph_l >= 1.0 {
                ph_l -= 1.0;
            }
            let next_sin_l = sin_l * cos_inc_l + cos_l * sin_inc_l;
            let next_cos_l = cos_l * cos_inc_l - sin_l * sin_inc_l;
            sin_l = next_sin_l;
            cos_l = next_cos_l;

            ph_r -= inc_r;
            if ph_r < 0.0 {
                ph_r += 1.0;
            }
            let next_sin_r = sin_r * cos_inc_r + cos_r * sin_inc_r;
            let next_cos_r = cos_r * cos_inc_r - sin_r * sin_inc_r;
            sin_r = next_sin_r;
            cos_r = next_cos_r;

            if rate_hz > 0.0 {
                lfo_phase += lfo_inc;
                if lfo_phase >= core::f32::consts::TAU {
                    lfo_phase -= core::f32::consts::TAU;
                }
                let next_mod_sin = mod_sin * mod_cos_inc + mod_cos * mod_sin_inc;
                let next_mod_cos = mod_cos * mod_cos_inc - mod_sin * mod_sin_inc;
                mod_sin = next_mod_sin;
                mod_cos = next_mod_cos;
            }
        }
        self.write = write;
        self.mp_phase_l = ph_l;
        self.mp_phase_r = ph_r;
        self.mp_hpf_l = hpf_l;
        self.mp_hpf_r = hpf_r;
        if rate_hz > 0.0 {
            self.phase = lfo_phase;
        }
    }

    fn phase_increment(&self) -> f32 {
        self.params.rate_hz * core::f32::consts::TAU / self.sample_rate
    }

    fn delay_frames(&self) -> f32 {
        (self.params.delay_ms * 0.001 * self.sample_rate).max(1.0)
    }

    fn depth_frames(&self) -> f32 {
        self.params.depth_ms * 0.001 * self.sample_rate
    }
}

/// 四点 Catmull-Rom / Hermite 三次插值读取调制延迟线，消除线性插值在半样本处的高频滚降抖动。
#[inline]
fn read_hermite(line: &[f32], write: usize, frames: f32) -> f32 {
    let i0 = frames as usize;
    let frac = frames - i0 as f32;
    let mask = MAX_DELAY_SAMPLES - 1;
    let idx0 = (write + MAX_DELAY_SAMPLES - i0) & mask;
    let idx_m1 = (idx0 + 1) & mask;
    let idx1 = idx0.wrapping_sub(1) & mask;
    let idx2 = idx0.wrapping_sub(2) & mask;
    crate::math::hermite4(line[idx_m1], line[idx0], line[idx1], line[idx2], frac)
}

#[inline]
fn read_with_sin(
    line: &[f32],
    write: usize,
    sin_val: f32,
    delay: f32,
    depth: f32,
    max: f32,
) -> f32 {
    let frames = (delay + depth * sin_val).clamp(2.0, max);
    read_hermite(line, write, frames)
}

#[inline]
fn triangle_lfo(phase: f32) -> f32 {
    let u = phase * (1.0 / core::f32::consts::TAU);
    if u < 0.25 {
        4.0 * u
    } else if u < 0.75 {
        2.0 - 4.0 * u
    } else {
        4.0 * u - 4.0
    }
}

fn advance(phase: f32, inc: f32) -> f32 {
    let next = phase + inc;
    if next >= core::f32::consts::TAU {
        next - core::f32::consts::TAU
    } else if next < 0.0 {
        next + core::f32::consts::TAU
    } else {
        next
    }
}

#[cfg(test)]
mod hermite_tests {
    use super::*;

    #[test]
    fn hermite4_preserves_high_frequency_energy_at_half_sample_delay() {
        // 10 kHz 正弦通过静态 10.5 样本分数延迟：
        // 2 点线性插值在 10 kHz @ 48 kHz 下衰减约 -2.4 dB（幅度 ~0.76），
        // 4 点 Hermite 插值应保持高保真（幅度 > 0.94）。
        let sr = 48_000.0_f32;
        let mut m = Modulation::new(sr);
        m.set_params(ModulationParams {
            kind: ModulationKind::Vibrato,
            rate_hz: 0.0,
            depth_ms: 0.0,
            delay_ms: 10.5 * 1000.0 / sr,
            feedback: 0.0,
            mix: 1.0,
            stereo_phase: 0.0,
            output_db: 0.0,
            ceiling_db: 0.0,
        });
        let n = 4096;
        let mut buf: Vec<f32> = (0..n)
            .map(|i| (core::f32::consts::TAU * 10_000.0 * i as f32 / sr).sin())
            .collect();
        m.process_mono(&mut buf);
        let rms = (buf[512..].iter().map(|s| s * s).sum::<f32>() / (n - 512) as f32).sqrt();
        let expected_sine_rms = core::f32::consts::FRAC_1_SQRT_2;
        let gain_ratio = rms / expected_sine_rms;
        assert!(
            gain_ratio > 0.94,
            "10 kHz 经 10.5 样本延迟的 Hermite4 幅度比应 > 0.94，实际 {gain_ratio:.4}"
        );
    }

    #[test]
    fn stereo_chorus_is_deterministic_across_reset() {
        let sr = 48_000.0_f32;
        let mut m = Modulation::new(sr);
        m.set_params(ModulationParams::for_kind(ModulationKind::Chorus));
        let orig_l: Vec<f32> = (0..2048)
            .map(|i| 0.4 * (core::f32::consts::TAU * 440.0 * i as f32 / sr).sin())
            .collect();
        let orig_r = orig_l.clone();

        let (mut l1, mut r1) = (orig_l.clone(), orig_r.clone());
        m.process_stereo(&mut l1, &mut r1);

        m.reset();
        let (mut l2, mut r2) = (orig_l, orig_r);
        m.process_stereo(&mut l2, &mut r2);

        assert_eq!(l1, l2);
        assert_eq!(r1, r2);
    }

    #[test]
    fn micropitch_doubler_widens_mono_vocal_without_clipping_or_nans() {
        let sr = 48_000.0_f32;
        let mut m = Modulation::new(sr);
        let mut params = ModulationParams::for_kind(ModulationKind::MicroPitch);
        params.mix = 0.5;
        params.depth_ms = 10.0; // ±10 cents
        m.set_params(params);

        let frames = 4096;
        let mono: Vec<f32> = (0..frames)
            .map(|i| 0.5 * libm::sinf(2.0 * core::f32::consts::PI * 440.0 * i as f32 / sr))
            .collect();
        let mut left = mono.clone();
        let mut right = mono.clone();
        m.process_stereo(&mut left, &mut right);

        assert!(left.iter().all(|v| v.is_finite()) && right.iter().all(|v| v.is_finite()));
        // 稳定段左右声道因反向移调与非对称 Haas 延迟必须产生明显立体声宽度（Side 能量 > 0.05）
        let side_rms = (left[1500..]
            .iter()
            .zip(&right[1500..])
            .map(|(l, r)| {
                let s = 0.5 * (l - r);
                s * s
            })
            .sum::<f32>()
            / (frames - 1500) as f32)
            .sqrt();
        assert!(
            side_rms > 0.05,
            "MicroPitch 加厚器必须产生清晰立体声宽度，实际 side_rms={side_rms}"
        );
    }

    #[test]
    fn micropitch_rate_hz_modulates_output() {
        let sr = 48_000.0_f32;
        let run = |rate_hz: f32| -> (Vec<f32>, Vec<f32>) {
            let mut m = Modulation::new(sr);
            let mut params = ModulationParams::for_kind(ModulationKind::MicroPitch);
            params.mix = 1.0;
            params.depth_ms = 8.0;
            params.rate_hz = rate_hz;
            m.set_params(params);
            let frames = 4096;
            let mono: Vec<f32> = (0..frames)
                .map(|i| 0.5 * libm::sinf(2.0 * core::f32::consts::PI * 440.0 * i as f32 / sr))
                .collect();
            let mut l = mono.clone();
            let mut r = mono;
            m.process_stereo(&mut l, &mut r);
            (l, r)
        };
        let (l0, r0) = run(0.0);
        let (l5, r5) = run(5.0);
        let diff_rms = (l0
            .iter()
            .zip(&l5)
            .chain(r0.iter().zip(&r5))
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>()
            / (l0.len() * 2) as f32)
            .sqrt();
        assert!(
            diff_rms > 1e-3,
            "micropitch_rate_hz must visibly modulate output (diff_rms={diff_rms})"
        );
    }
    #[test]
    fn modulation_output_db_trims_and_ceiling_bounds_feedback() {
        let sr = 48_000.0_f32;
        let run = |output_db: f32, ceiling_db: f32, feedback: f32| {
            let mut m = Modulation::new(sr);
            m.set_params(ModulationParams {
                kind: ModulationKind::Chorus,
                rate_hz: 0.0,
                depth_ms: 0.0,
                delay_ms: 5.0,
                feedback,
                mix: 1.0,
                stereo_phase: 0.0,
                output_db,
                ceiling_db,
            });
            let mut l: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.09).sin() * 0.5).collect();
            let mut r = l.clone();
            m.process_stereo(&mut l, &mut r);
            let peak = l[2400..].iter().fold(0.0f32, |a, &v| a.max(v.abs()));
            (l, r, peak)
        };
        let (_, _, base) = run(0.0, 0.0, 0.0);
        let (_, _, trimmed) = run(-6.0, 0.0, 0.0);
        assert!(base > 0.3, "基准合唱输出应可闻: {base}");
        let ratio = trimmed / base;
        assert!(
            (ratio - 0.501).abs() < 0.04,
            "output_db=-6 应约 0.5x: ratio={ratio}"
        );
        let (l, r, _) = run(0.0, -12.0, 0.9);
        let ceil = 10f32.powf(-12.0 / 20.0);
        assert!(
            l.iter().chain(r.iter()).all(|v| v.abs() <= ceil + 1e-5),
            "ceiling=-12 应钳住高反馈合唱输出"
        );
    }

    #[test]
    fn chorus_flanger_vibrato_produce_distinct_signatures() {
        let sr = 48_000.0_f32;
        let n = 4800;
        let input: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / sr;
                0.35 * (t * core::f32::consts::TAU * 220.0).sin()
                    + 0.25 * (t * core::f32::consts::TAU * 660.0).sin()
            })
            .collect();
        let render = |kind: ModulationKind| -> (Vec<f32>, Vec<f32>) {
            let mut m = Modulation::new(sr);
            m.set_params(ModulationParams::for_kind(kind));
            let mut l = input.clone();
            let mut r = input.clone();
            m.process_stereo(&mut l, &mut r);
            (l, r)
        };
        let rms_diff = |a: &[f32], b: &[f32]| -> f32 {
            (a.iter()
                .zip(b.iter())
                .map(|(x, y)| (x - y) * (x - y))
                .sum::<f32>()
                / a.len() as f32)
                .sqrt()
        };
        let (cl, cr) = render(ModulationKind::Chorus);
        let (fl, fr) = render(ModulationKind::Flanger);
        let (vl, _) = render(ModulationKind::Vibrato);

        let chorus_side = rms_diff(&cl, &cr);
        let cf_diff = rms_diff(&cl, &fl);
        let cv_diff = rms_diff(&cl, &vl);
        let fv_diff = rms_diff(&fl, &vl);
        let flanger_side = rms_diff(&fl, &fr);

        assert!(
            chorus_side > 0.02,
            "Chorus must produce stereo decorrelation (side={chorus_side})"
        );
        assert!(
            flanger_side < 1e-4,
            "Default Flanger has stereo_phase=0 (side={flanger_side})"
        );
        assert!(
            cf_diff > 0.05 && cv_diff > 0.05 && fv_diff > 0.05,
            "Chorus/Flanger/Vibrato must differ audibly (cf={cf_diff}, cv={cv_diff}, fv={fv_diff})"
        );
    }

    #[test]
    fn chorus_and_micropitch_preserve_loudness_at_half_mix() {
        let sr = 48_000.0_f32;
        let n = 24_000usize;
        let dry: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / sr;
                0.25 * libm::sinf(core::f32::consts::TAU * 220.0 * t)
                    + 0.2 * libm::sinf(core::f32::consts::TAU * 660.0 * t)
                    + 0.15 * libm::sinf(core::f32::consts::TAU * 1320.0 * t)
            })
            .collect();
        let rms =
            |s: &[f32]| -> f32 { (s.iter().map(|&x| x * x).sum::<f32>() / s.len() as f32).sqrt() };
        let dry_rms = rms(&dry[4096..]);
        for kind in [ModulationKind::Chorus, ModulationKind::MicroPitch] {
            let mut m = Modulation::new(sr);
            let mut p = ModulationParams::for_kind(kind);
            p.mix = 0.5;
            m.set_params(p);
            let mut l = dry.clone();
            let mut r = dry.clone();
            m.process_stereo(&mut l, &mut r);
            let wet_rms = rms(&l[4096..]);
            let delta_db = 20.0 * libm::log10f((wet_rms / dry_rms).max(1e-9));
            assert!(
                delta_db > -2.0 && delta_db < 2.0,
                "{kind:?} at mix=0.5 should preserve loudness within ±2 dB, got {delta_db:+.2} dB"
            );
        }
    }

    #[test]
    fn live_mix_and_output_gain_step_automation_is_smoothed() {
        let mut m = Modulation::new(48_000.0);
        let mut p = ModulationParams::for_kind(ModulationKind::Chorus);
        p.mix = 0.2;
        p.output_db = 0.0;
        m.set_params(p);
        let mut l = vec![0.4f32; 256];
        let mut r = vec![0.4f32; 256];
        m.process_stereo(&mut l, &mut r);
        let last_before = l[255];

        p.mix = 1.0;
        p.output_db = 6.0;
        m.set_params(p);
        let mut l2 = vec![0.4f32; 256];
        let mut r2 = vec![0.4f32; 256];
        m.process_stereo(&mut l2, &mut r2);
        let step_delta = (l2[0] - last_before).abs();
        assert!(
            step_delta < 0.05,
            "modulation live mix/output step should ramp smoothly, got delta {step_delta}"
        );
    }
}
