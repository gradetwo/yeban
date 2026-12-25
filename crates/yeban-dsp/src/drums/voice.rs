//! 13 个鼓机音色的**合成配方**（信号发生层）[ARCH-RT-001, ARCH-DET-001]。

use crate::envelope::Adsr;
use crate::filter::LadderFilter;
use crate::math::sanitise_sample_rate;
use crate::noise::Rng;

use super::DrumKitParams;
use super::anatomy::{AnatomyVoice, KickStyle};

/// 踩镲的方波支路条数（经典 808 踩镲的做法是"多条非谐方波"）。
pub(super) const HAT_PARTIALS: usize = 6;

/// 踩镲 6 条方波的**频率比值**。
pub(super) const HAT_RATIOS: [f32; HAT_PARTIALS] = [
    core::f32::consts::SQRT_2, // √2
    1.732_050_8,               // √3
    2.236_068,                 // √5
    2.645_751_3,               // √7
    3.316_624_8,               // √11
    3.605_551_3,               // √13
];

/// 带通的谐振旋钮值。取 `0.0`：带通是"两个低通之差"，端点由截止频率定，
pub(super) const BANDPASS_RESONANCE: f32 = 0.0;

/// 带通的驱动旋钮值。取 `0.0`（`LadderFilter::configure` 的驱动底部是单位增益，
pub(super) const BANDPASS_DRIVE: f32 = 0.0;

/// `f32` 能精确表示一切整数上界的下一档：`2²⁴`。
const TWO_POW_24: f32 = 16_777_216.0;

/// `2³²`（一个周期对应的定标）。
const TWO_POW_32: f32 = 4_294_967_296.0;

/// PolyBLEP 二阶多项式校正残差（消除方波跳变沿的高频混叠折返）。
#[inline(always)]
fn poly_blep(t: f32, dt: f32) -> f32 {
    if dt <= 0.0 {
        return 0.0;
    }
    if t < dt {
        let u = t / dt;
        u + u - u * u - 1.0
    } else if t > 1.0 - dt {
        let u = (t - 1.0) / dt;
        u * u + u + u + 1.0
    } else {
        0.0
    }
}

/// `u32` 定点相位 → PolyBLEP 限带方波（保持奇次谐波亮度，抑制折返刺耳混叠）。
#[inline(always)]
fn poly_blep_square(phase: u32, inc: f32) -> f32 {
    let t = (phase >> 8) as f32 * (1.0 / TWO_POW_24);
    let dt = (inc * (1.0 / TWO_POW_32)).clamp(0.0, 0.5);
    let mut sq = if t < 0.5 { 1.0 } else { -1.0 };
    sq += poly_blep(t, dt);
    let t_half = if t >= 0.5 { t - 0.5 } else { t + 0.5 };
    sq -= poly_blep(t_half, dt);
    sq
}

/// `u32` 定点相位 → 正弦值。
#[inline]
#[must_use]
pub(super) fn sine_from_phase(phase: u32) -> f32 {
    let turns = (phase >> 8) as f32 * (1.0 / TWO_POW_24);
    libm::sinf(turns * core::f32::consts::TAU)
}

/// 频率 → 相位增量（`2³²` 定标，`f32`）。
#[inline]
#[must_use]
pub(super) fn increment_for(freq_hz: f32, sample_rate: f32) -> f32 {
    let turns = (freq_hz / sample_rate).clamp(0.0, 0.5);
    let increment = turns * TWO_POW_32;
    if increment.is_finite() {
        increment.max(1.0)
    } else {
        1.0
    }
}

/// 高通的级数：`x − LP(lo)` 级联这么多次。
const HIGHPASS_STAGES: usize = 4;

/// 带通：`LP(hi)` ∘ `hp` 级联 [`HIGHPASS_STAGES`] 次，`hp(v) = v − LP(lo)(v)`。
#[derive(Clone, Copy, Debug)]
pub(super) struct Band {
    /// 各级高通用的低通（截止 `lo`，**各自独立的状态**）。
    low: [LadderFilter; HIGHPASS_STAGES],
    /// 上沿低通（截止 `hi`）。
    high: LadderFilter,
}

impl Band {
    /// 空带通：系数取 [`LadderFilter::new`] 的默认值，状态归零。
    pub(super) const IDLE: Self = Self {
        low: [LadderFilter::new(); HIGHPASS_STAGES],
        high: LadderFilter::new(),
    };

    /// 只换系数、**保留状态**（`set_params` 作用在在响的一击上时用）。
    pub(super) fn reconfigure(&mut self, sample_rate: f32, lo_hz: f32, hi_hz: f32) {
        self.low[0].configure(sample_rate, lo_hz, BANDPASS_RESONANCE, BANDPASS_DRIVE);
        let master = self.low[0];
        for filter in &mut self.low[1..] {
            filter.copy_coeffs_from(&master);
        }
        self.high
            .configure(sample_rate, hi_hz, BANDPASS_RESONANCE, BANDPASS_DRIVE);
    }

    /// 过一个样本。
    #[inline]
    pub(super) fn process(&mut self, input: f32) -> f32 {
        let mut value = input;
        for filter in &mut self.low {
            value -= filter.process_zero_fb_unity_drive(value);
        }
        self.high.process_zero_fb_unity_drive(value)
    }
}

/// 一个槽位的**信号发生器状态**。
#[derive(Clone, Copy, Debug)]
pub(super) struct Generator {
    /// [`super::DrumVoice`] 的 `u8` 判别值。`u8` 而不是枚举，
    voice: u8,
    /// 相位累加器（`2³²` 一周期）。
    phases: [u32; HAT_PARTIALS],
    /// 静态相位增量（snare 的 2 个音调振荡器 / 踩镲的 6 条方波）。
    incs: [f32; HAT_PARTIALS],
    /// kick 的**尾巴**（音高包络走完后）相位增量。
    inc_lo: f32,
    /// kick 的**起始**相位增量（音高包络 = 1 时）。
    inc_hi: f32,
    /// snare 的音调分量电平。
    tone_level: f32,
    /// snare 的噪声分量电平。
    noise_level: f32,
    /// **音色电平**（`KickParams::level` 等，`0..=1`）。
    voice_level: f32,
    /// 白噪声源（每槽一份，触发时按确定性种子播种）。
    rng: Rng,
    /// 带通（两级高通 + 一级低通，见 [`Band`]）。
    band: Band,
    /// kick：音高下滑包络。
    pitch_env: Adsr,
    /// kick 幅度 / snare 音调分量 / 踩镲整体幅度。
    body_env: Adsr,
    /// snare 噪声分量 / clap 长尾巴。
    tail_env: Adsr,
    /// clap 的短促串包络（每个 onset 重触发一次）。
    burst_env: Adsr,
    /// 距触发的帧数（clap 的 burst 定时用整数帧，确定性）。
    frame: u64,
    /// clap 已经发出的 onset 个数（从 0 起）。
    burst_index: u32,
    /// clap 的 onset 总数（`>= 1`）。
    bursts: u32,
    /// clap 的 onset 间隔（帧，`>= 1`）。
    spacing_frames: u64,
    /// 是否已进入窃取/闭镲淡出。淡出期间**不再**重触发 clap 的 onset ——
    choking: bool,
    /// Anatomy 底鼓声部（只在 `voice == VOICE_KICK` 且 `anatomy_kick` 时用）。
    anatomy: AnatomyVoice,
    /// kick 槽位当前是不是 Anatomy 声部（由 `DrumKitParams::kick_style` 定，
    anatomy_kick: bool,
    /// 808 低音软饱和的增益系数（只在 `voice == VOICE_BASS808` 且
    drive_k: f32,
    /// `tanh(drive_k)`：饱和曲线的归一化分母（`reconfigure` 时算好，
    drive_norm: f32,
    /// 这一击的**音高比率**（逐拍音高，T-DRUM-15；由 [`super::DrumHit`]
    pitch_ratio: f32,
    velocity_gain: f32,
    slide_from_inc: Option<f32>,
    fm_amount: f32,
    squeak_amount: f32,
    bleed_amount: f32,
    talking_amount: f32,
    phonk_amount: f32,
}

/// 基频 × 音高比率（系数层）：比率恰为 `1.0` 时**原样返回**
fn pitched_hz(freq_hz: f32, pitch_ratio: f32) -> f32 {
    if pitch_ratio == 1.0 {
        freq_hz
    } else {
        freq_hz * pitch_ratio
    }
}

/// 808 drive → tanh 增益的映射跨度：`k = 1 + drive · SPAN`，
const BASS808_DRIVE_K_SPAN: f32 = 9.0;

impl Generator {
    /// 空发生器：全部包络 Idle、相位与滤波器状态归零。
    pub(super) const IDLE: Self = Self {
        voice: 0,
        phases: [0; HAT_PARTIALS],
        incs: [0.0; HAT_PARTIALS],
        inc_lo: 1.0,
        inc_hi: 1.0,
        tone_level: 0.0,
        noise_level: 0.0,
        voice_level: 0.0,
        rng: Rng::new(1),
        band: Band::IDLE,
        pitch_env: Adsr::new(),
        body_env: Adsr::new(),
        tail_env: Adsr::new(),
        burst_env: Adsr::new(),
        frame: 0,
        burst_index: 0,
        bursts: 1,
        spacing_frames: 1,
        choking: false,
        anatomy: AnatomyVoice::IDLE,
        anatomy_kick: false,
        drive_k: 0.0,
        drive_norm: 1.0,
        pitch_ratio: 1.0,
        velocity_gain: 1.0,
        slide_from_inc: None,
        fm_amount: 0.0,
        squeak_amount: 0.0,
        bleed_amount: 0.0,
        talking_amount: 0.0,
        phonk_amount: 0.0,
    };

    /// 触发一个音色：把 `kit` 解析成系数，并把"本帧就发声"的包络 gate_on。
    #[allow(dead_code)]
    pub(super) fn new(
        voice: u8,
        kit: &DrumKitParams,
        sample_rate: f32,
        seed: u32,
        gain: f32,
        pitch_ratio: f32,
    ) -> Self {
        Self::new_with_slide(voice, kit, sample_rate, seed, gain, pitch_ratio, None)
    }

    pub(super) fn new_with_slide(
        voice: u8,
        kit: &DrumKitParams,
        sample_rate: f32,
        seed: u32,
        gain: f32,
        pitch_ratio: f32,
        slide_from_inc: Option<f32>,
    ) -> Self {
        let mut generator = Self {
            voice,
            rng: Rng::new(seed),
            pitch_ratio,
            velocity_gain: if gain.is_finite() {
                gain.clamp(0.0, 1.0)
            } else {
                1.0
            },
            slide_from_inc,
            ..Self::IDLE
        };
        if voice == super::VOICE_KICK {
            generator.anatomy.trigger(&kit.anatomy, gain);
        }
        generator.reconfigure(kit, sample_rate);
        match voice {
            super::VOICE_KICK => {
                if generator.anatomy_kick {
                    generator.anatomy.gate_on();
                } else {
                    generator.pitch_env.gate_on();
                    generator.body_env.gate_on();
                }
            }
            super::VOICE_SNARE => {
                generator.body_env.gate_on();
                generator.tail_env.gate_on();
                if generator.bleed_amount > 0.0 {
                    generator.burst_env.gate_on();
                }
            }
            super::VOICE_CLOSED_HAT | super::VOICE_OPEN_HAT => {
                generator.body_env.gate_on();
            }
            super::VOICE_CLAP => {
                generator.gate_clap_onset();
            }
            super::VOICE_TOM_LOW | super::VOICE_TOM_MID | super::VOICE_TOM_HIGH => {
                generator.pitch_env.gate_on();
                generator.body_env.gate_on();
            }
            super::VOICE_BASS808 => {
                generator.pitch_env.gate_on();
                generator.body_env.gate_on();
                if generator.fm_amount > 0.0 {
                    generator.tail_env.gate_on();
                }
            }
            super::VOICE_RIMSHOT => {
                generator.body_env.gate_on();
                generator.tail_env.gate_on();
                if generator.squeak_amount > 0.0 {
                    generator.pitch_env.gate_on();
                }
            }
            super::VOICE_SHAKER | super::VOICE_COWBELL | super::VOICE_CRASH | super::VOICE_RIDE => {
                generator.body_env.gate_on();
            }
            _ => {}
        }
        generator
    }

    /// 音色的 `u8` 判别值。
    #[must_use]
    pub(super) const fn target_inc(&self) -> f32 {
        self.inc_lo
    }

    pub(super) const fn voice(&self) -> u8 {
        self.voice
    }

    /// 当前**输出幅度包络**（用作窃取优先级里的"振幅能量"）。
    #[must_use]
    pub(super) fn level(&self) -> f32 {
        match self.voice {
            super::VOICE_KICK => {
                if self.anatomy_kick {
                    self.anatomy.level(self.frame)
                } else {
                    self.body_env.value()
                }
            }
            super::VOICE_CLOSED_HAT | super::VOICE_OPEN_HAT => self.body_env.value(),
            super::VOICE_SNARE => self
                .body_env
                .value()
                .max(self.tail_env.value())
                .max(self.burst_env.value()),
            super::VOICE_CLAP => self.burst_env.value().max(self.tail_env.value()),
            super::VOICE_TOM_LOW
            | super::VOICE_TOM_MID
            | super::VOICE_TOM_HIGH
            | super::VOICE_BASS808 => self.body_env.value(),
            super::VOICE_RIMSHOT => self.body_env.value().max(self.tail_env.value()),
            super::VOICE_SHAKER | super::VOICE_COWBELL | super::VOICE_CRASH | super::VOICE_RIDE => {
                self.body_env.value()
            }
            _ => 0.0,
        }
    }

    /// 本槽位是否已经发声完毕（可以回收）。
    #[must_use]
    pub(super) fn is_finished(&self) -> bool {
        match self.voice {
            super::VOICE_KICK => {
                if self.anatomy_kick {
                    self.anatomy.is_finished(self.frame)
                } else {
                    !self.body_env.is_active()
                }
            }
            super::VOICE_CLOSED_HAT | super::VOICE_OPEN_HAT => !self.body_env.is_active(),
            super::VOICE_SNARE => !self.body_env.is_active() && !self.tail_env.is_active(),
            super::VOICE_CLAP => {
                self.burst_index + 1 >= self.bursts
                    && !self.burst_env.is_active()
                    && !self.tail_env.is_active()
            }
            super::VOICE_TOM_LOW
            | super::VOICE_TOM_MID
            | super::VOICE_TOM_HIGH
            | super::VOICE_BASS808 => !self.body_env.is_active(),
            super::VOICE_RIMSHOT => !self.body_env.is_active() && !self.tail_env.is_active(),
            super::VOICE_SHAKER | super::VOICE_COWBELL | super::VOICE_CRASH | super::VOICE_RIDE => {
                !self.body_env.is_active()
            }
            _ => true,
        }
    }

    /// 进入淡出（窃取/闭镲 choke）：每个包络都用 [ARCH-RT-004] 的 3 ms
    pub(super) fn begin_fade(&mut self) {
        self.choking = true;
        self.pitch_env.start_steal_fade();
        self.body_env.start_steal_fade();
        self.tail_env.start_steal_fade();
        self.burst_env.start_steal_fade();
        self.anatomy.begin_fade();
    }

    /// 按新的 `kit` 重算"参数 → 系数"的映射，**保留全部状态值**
    pub(super) fn reconfigure(&mut self, kit: &DrumKitParams, sample_rate: f32) {
        let sample_rate = sanitise_sample_rate(sample_rate);
        match self.voice {
            super::VOICE_KICK => {
                if kit.kick_style == KickStyle::Anatomy {
                    self.anatomy_kick = true;
                    self.voice_level = 1.0;
                    self.anatomy.reconfigure(&kit.anatomy, sample_rate);
                } else {
                    self.anatomy_kick = false;
                    let params = &kit.kick;
                    let vel = self.velocity_gain;
                    self.voice_level = params.level;
                    self.inc_lo = increment_for(params.tune_hz, sample_rate);
                    self.inc_hi = increment_for(params.glide_hz * (0.90 + 0.10 * vel), sample_rate);
                    self.pitch_env
                        .set_params(0.0, params.glide_s, 0.0, params.glide_s);
                    let decay_s = params.decay_s * (0.76 + 0.24 * vel);
                    self.body_env
                        .set_params(params.attack_s, decay_s, 0.0, decay_s);
                }
            }
            super::VOICE_SNARE => {
                let params = &kit.snare;
                let vel = self.velocity_gain;
                self.voice_level = params.level;
                self.incs = [0.0; HAT_PARTIALS];
                self.incs[0] = increment_for(params.tone_hz, sample_rate);
                self.incs[1] = increment_for(params.tone_hz * params.tone_ratio, sample_rate);
                self.tone_level = params.tone_level;
                self.noise_level = params.noise_level;
                let lp_hz = (params.noise_lowpass_hz * (0.62 + 0.38 * vel))
                    .max(params.noise_highpass_hz + 200.0);
                let noise_decay_s = params.noise_decay_s * (0.70 + 0.30 * vel);
                self.band
                    .reconfigure(sample_rate, params.noise_highpass_hz, lp_hz);
                self.body_env.set_params(
                    params.attack_s,
                    params.tone_decay_s,
                    0.0,
                    params.tone_decay_s,
                );
                self.bleed_amount = params.bleed;
                self.tail_env
                    .set_params(params.attack_s, noise_decay_s, 0.0, noise_decay_s);
                if params.bleed > 0.0 {
                    let bleed_decay = (noise_decay_s + params.bleed * 0.16).min(0.42);
                    self.burst_env
                        .set_params(0.002, bleed_decay, 0.0, bleed_decay);
                    self.drive_k = 1.0 + params.bleed * 1.4;
                    self.drive_norm = 1.0 / crate::math::fast_tanh_pade76(self.drive_k);
                } else {
                    self.drive_k = 0.0;
                    self.drive_norm = 1.0;
                }
            }
            super::VOICE_CLOSED_HAT | super::VOICE_OPEN_HAT => {
                let params = &kit.hihat;
                let vel = self.velocity_gain;
                self.voice_level = params.level;
                let base_decay_s = if self.voice == super::VOICE_CLOSED_HAT {
                    params.closed_decay_s
                } else {
                    params.open_decay_s
                };
                let decay_s = base_decay_s * (0.64 + 0.36 * vel);
                let lp_hz =
                    (params.lowpass_hz * (0.55 + 0.45 * vel)).max(params.highpass_hz + 400.0);
                for (index, increment) in self.incs.iter_mut().enumerate() {
                    *increment = increment_for(params.base_hz * HAT_RATIOS[index], sample_rate);
                }
                self.band
                    .reconfigure(sample_rate, params.highpass_hz, lp_hz);
                self.body_env
                    .set_params(params.attack_s, decay_s, 0.0, decay_s);
            }
            super::VOICE_CLAP => {
                let params = &kit.clap;
                let vel = self.velocity_gain;
                self.voice_level = params.level;
                let lp_hz =
                    (params.lowpass_hz * (0.70 + 0.30 * vel)).max(params.highpass_hz + 300.0);
                self.band
                    .reconfigure(sample_rate, params.highpass_hz, lp_hz);
                self.bursts = params.bursts;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let spacing = (params.burst_spacing_s * sample_rate) as u64;
                self.spacing_frames = spacing.max(1);
                self.burst_env.set_params(
                    params.attack_s,
                    params.burst_decay_s,
                    0.0,
                    params.burst_decay_s,
                );
                self.tail_env
                    .set_params(params.attack_s, params.decay_s, 0.0, params.decay_s);
            }
            super::VOICE_TOM_LOW | super::VOICE_TOM_MID | super::VOICE_TOM_HIGH => {
                let params = &kit.tom;
                self.voice_level = params.level;
                let ratio = match self.voice {
                    super::VOICE_TOM_LOW => super::TOM_LOW_RATIO,
                    super::VOICE_TOM_HIGH => super::TOM_HIGH_RATIO,
                    _ => 1.0,
                };
                self.talking_amount = params.talking;
                let base_hz = pitched_hz(params.tune_hz * ratio, self.pitch_ratio);
                let glide_hz = pitched_hz(params.glide_hz * ratio, self.pitch_ratio);
                if params.talking > 0.0 {
                    let bend_mult = 1.0 + 0.55 * params.talking;
                    self.inc_lo = increment_for(base_hz, sample_rate);
                    self.inc_hi = increment_for((base_hz * bend_mult).max(glide_hz), sample_rate);
                    let arch_atk = 0.016 + 0.018 * params.talking;
                    let arch_dec = params.glide_s.max(0.095 + 0.055 * params.talking);
                    self.pitch_env.set_params(arch_atk, arch_dec, 0.0, arch_dec);
                    self.drive_k = 1.0 + 1.8 * params.talking;
                    self.drive_norm = 1.0 / crate::math::fast_tanh_pade76(self.drive_k);
                } else {
                    self.inc_lo = increment_for(base_hz, sample_rate);
                    self.inc_hi = increment_for(glide_hz, sample_rate);
                    self.pitch_env
                        .set_params(0.0, params.glide_s, 0.0, params.glide_s);
                    self.drive_k = 0.0;
                    self.drive_norm = 1.0;
                }
                self.body_env
                    .set_params(params.attack_s, params.decay_s, 0.0, params.decay_s);
            }
            super::VOICE_BASS808 => {
                let params = &kit.bass808;
                let vel = self.velocity_gain;
                self.voice_level = params.level;
                self.inc_lo =
                    increment_for(pitched_hz(params.tune_hz, self.pitch_ratio), sample_rate);
                let (glide_hi, glide_s) = if let Some(prev_inc) = self.slide_from_inc {
                    let slide_time = if params.portamento_s > 0.0 {
                        params.portamento_s
                    } else {
                        params.glide_s.max(0.045)
                    };
                    (prev_inc, slide_time)
                } else {
                    (
                        increment_for(pitched_hz(params.glide_hz, self.pitch_ratio), sample_rate),
                        params.glide_s,
                    )
                };
                self.inc_hi = glide_hi;
                self.pitch_env.set_params(0.0, glide_s, 0.0, glide_s);
                self.body_env
                    .set_params(params.attack_s, params.decay_s, 0.0, params.decay_s);
                self.fm_amount = params.fm;
                if params.fm > 0.0 {
                    self.tail_env.set_params(0.0005, 0.052, 0.0, 0.052);
                }
                let eff_drive = params.drive * (0.65 + 0.35 * vel);
                if eff_drive > 0.0 {
                    self.drive_k = 1.0 + eff_drive * BASS808_DRIVE_K_SPAN;
                    self.drive_norm = 1.0 / crate::math::fast_tanh_pade76(self.drive_k);
                } else {
                    self.drive_k = 0.0;
                    self.drive_norm = 1.0;
                }
            }
            super::VOICE_RIMSHOT => {
                let params = &kit.rim;
                self.voice_level = params.level;
                self.incs = [0.0; HAT_PARTIALS];
                self.incs[0] = increment_for(params.tone_hz, sample_rate);
                self.tone_level = RIM_TONE_LEVEL;
                self.noise_level = RIM_NOISE_LEVEL;
                self.band.reconfigure(
                    sample_rate,
                    params.noise_highpass_hz,
                    params.noise_lowpass_hz,
                );
                self.body_env
                    .set_params(params.attack_s, params.decay_s, 0.0, params.decay_s);
                self.squeak_amount = params.squeak;
                let tail_s = params.decay_s * RIM_TAIL_RATIO;
                self.tail_env
                    .set_params(params.attack_s, tail_s, 0.0, tail_s);
                if params.squeak > 0.0 {
                    let base_hz = params.tone_hz.clamp(950.0, 2600.0);
                    self.inc_lo = increment_for(base_hz * 0.72, sample_rate);
                    self.inc_hi = increment_for(base_hz * 1.48, sample_rate);
                    let sq_decay = params.decay_s.max(0.065);
                    self.body_env.set_params(0.003, sq_decay, 0.0, sq_decay);
                    self.pitch_env
                        .set_params(0.011, sq_decay * 0.78, 0.0, sq_decay * 0.78);
                }
            }
            super::VOICE_SHAKER => {
                let params = &kit.shaker;
                self.voice_level = params.level;
                self.band
                    .reconfigure(sample_rate, params.highpass_hz, params.lowpass_hz);
                self.body_env
                    .set_params(params.attack_s, params.decay_s, 0.0, params.decay_s);
            }
            super::VOICE_COWBELL => {
                let params = &kit.cowbell;
                self.voice_level = params.level;
                self.phonk_amount = params.phonk;
                self.incs = [0.0; HAT_PARTIALS];
                self.incs[0] =
                    increment_for(pitched_hz(params.freq_a_hz, self.pitch_ratio), sample_rate);
                self.incs[1] =
                    increment_for(pitched_hz(params.freq_b_hz, self.pitch_ratio), sample_rate);
                if params.phonk > 0.0 {
                    let hp = pitched_hz(params.highpass_hz, self.pitch_ratio).clamp(200.0, 4000.0);
                    let lp =
                        pitched_hz(params.lowpass_hz, self.pitch_ratio).clamp(hp + 400.0, 14_000.0);
                    self.band.reconfigure(sample_rate, hp, lp);
                    self.drive_k = 1.0 + 2.6 * params.phonk;
                    self.drive_norm = 1.0 / crate::math::fast_tanh_pade76(self.drive_k);
                } else {
                    self.band
                        .reconfigure(sample_rate, params.highpass_hz, params.lowpass_hz);
                    self.drive_k = 0.0;
                    self.drive_norm = 1.0;
                }
                self.body_env
                    .set_params(params.attack_s, params.decay_s, 0.0, params.decay_s);
            }
            super::VOICE_CRASH => {
                let params = &kit.crash;
                self.voice_level = params.level;
                for (index, increment) in self.incs.iter_mut().enumerate() {
                    *increment = increment_for(params.base_hz * HAT_RATIOS[index], sample_rate);
                }
                self.band
                    .reconfigure(sample_rate, params.highpass_hz, params.lowpass_hz);
                self.body_env
                    .set_params(params.attack_s, params.decay_s, 0.0, params.decay_s);
            }
            super::VOICE_RIDE => {
                let params = &kit.ride;
                self.voice_level = params.level;
                for (index, increment) in self.incs.iter_mut().enumerate() {
                    *increment = increment_for(params.base_hz * HAT_RATIOS[index], sample_rate);
                }
                self.band
                    .reconfigure(sample_rate, params.highpass_hz, params.lowpass_hz);
                self.body_env
                    .set_params(params.attack_s, params.decay_s, 0.0, params.decay_s);
            }
            _ => {}
        }
    }

    /// gate_on 当前 `burst_index` 对应的那一个 onset（无清零重触发，避免 1 样本跌零咔嗒）。
    fn gate_clap_onset(&mut self) {
        if self.burst_index + 1 >= self.bursts {
            self.tail_env.gate_on();
        } else {
            self.burst_env.gate_on();
        }
    }

    /// 推进一个样本并返回它。**实时路径**：零分配、零锁、零 I/O。
    #[inline]
    pub(super) fn next(&mut self) -> f32 {
        let value = match self.voice {
            super::VOICE_KICK => {
                if self.anatomy_kick {
                    self.anatomy.next(self.frame)
                } else {
                    self.kick()
                }
            }
            super::VOICE_SNARE => self.snare(),
            super::VOICE_CLOSED_HAT | super::VOICE_OPEN_HAT => self.hihat(),
            super::VOICE_CLAP => self.clap(),
            super::VOICE_TOM_LOW | super::VOICE_TOM_MID | super::VOICE_TOM_HIGH => {
                let raw = self.kick();
                if self.talking_amount > 0.0 {
                    let overtone = sine_from_phase(self.phases[0].wrapping_mul(2))
                        * (0.24 * self.talking_amount)
                        * self.body_env.value();
                    crate::math::fast_tanh_pade76(self.drive_k * (raw + overtone)) * self.drive_norm
                } else {
                    raw
                }
            }
            super::VOICE_BASS808 => {
                let raw = if self.fm_amount > 0.0 {
                    let glide = self.pitch_env.process(true);
                    let inc = self.inc_lo + (self.inc_hi - self.inc_lo) * glide;
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let step = inc as u32;
                    let mod_env = self.tail_env.process(true);
                    let mod_val = sine_from_phase(self.phases[1]);
                    #[allow(clippy::cast_possible_truncation)]
                    let pm = (mod_val * (self.fm_amount * 0.14 * mod_env) * 4_294_967_296.0) as i32
                        as u32;
                    let value = sine_from_phase(self.phases[0].wrapping_add(pm));
                    self.phases[0] = self.phases[0].wrapping_add(step);
                    self.phases[1] = self.phases[1].wrapping_add(step.wrapping_mul(2));
                    value * self.body_env.process(true)
                } else {
                    self.kick()
                };
                if self.drive_k > 0.0 {
                    crate::math::fast_tanh_pade76(self.drive_k * raw) * self.drive_norm
                } else {
                    raw
                }
            }
            super::VOICE_RIMSHOT => self.rimshot(),
            super::VOICE_SHAKER => self.shaker(),
            super::VOICE_COWBELL => self.cowbell(),
            super::VOICE_CRASH | super::VOICE_RIDE => self.hihat(),
            _ => 0.0,
        };
        self.frame = self.frame.saturating_add(1);
        value * self.voice_level
    }

    /// 底鼓：一条**下滑正弦**。
    #[inline]
    fn kick(&mut self) -> f32 {
        let glide = self.pitch_env.process(true);
        let increment = self.inc_lo + (self.inc_hi - self.inc_lo) * glide;
        let value = sine_from_phase(self.phases[0]);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let step = increment as u32;
        self.phases[0] = self.phases[0].wrapping_add(step);
        value * self.body_env.process(true)
    }

    /// 军鼓：**两个固定频率正弦 + 带通白噪声**。
    #[inline]
    fn snare(&mut self) -> f32 {
        let first = sine_from_phase(self.phases[0]);
        let second = sine_from_phase(self.phases[1]);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let step0 = self.incs[0] as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let step1 = self.incs[1] as u32;
        self.phases[0] = self.phases[0].wrapping_add(step0);
        self.phases[1] = self.phases[1].wrapping_add(step1);
        let tone = (first + second) * 0.5 * self.tone_level * self.body_env.process(true);
        let white = self.rng.next_bipolar();
        let bp = self.band.process(white);
        let noise = bp * self.noise_level * self.tail_env.process(true);
        if self.bleed_amount > 0.0 {
            let bleed = bp * (self.bleed_amount * 0.34) * self.burst_env.process(true);
            let raw = tone + noise + bleed;
            crate::math::fast_tanh_pade76(raw * self.drive_k) * self.drive_norm
        } else {
            tone + noise
        }
    }

    /// 踩镲：**6 条非谐方波 → 带通 → 幅度包络**。
    #[inline]
    fn hihat(&mut self) -> f32 {
        let mut sum = 0.0f32;
        for index in 0..HAT_PARTIALS {
            sum += poly_blep_square(self.phases[index], self.incs[index]);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let step = self.incs[index] as u32;
            self.phases[index] = self.phases[index].wrapping_add(step);
        }
        let mixed = sum * (1.0 / HAT_PARTIALS as f32);
        self.band.process(mixed) * self.body_env.process(true)
    }

    /// 拍手：**带通白噪声 × 多个短促 onset 的包络**。
    #[inline]
    fn clap(&mut self) -> f32 {
        if !self.choking {
            while self.burst_index + 1 < self.bursts {
                let next_at = u64::from(self.burst_index + 1).saturating_mul(self.spacing_frames);
                if self.frame < next_at {
                    break;
                }
                self.burst_index += 1;
                self.gate_clap_onset();
            }
        }
        let white = self.rng.next_bipolar();
        let noise = self.band.process(white);
        let envelope = self
            .burst_env
            .process(true)
            .max(self.tail_env.process(true));
        noise * envelope
    }

    /// 边击：**高频正弦体 + 短带通噪声**（木质敲击的配方近似）。
    #[inline]
    fn rimshot(&mut self) -> f32 {
        if self.squeak_amount > 0.0 {
            let env = self.body_env.process(true);
            let p_env = self.pitch_env.process(true);
            let inc = self.inc_lo + (self.inc_hi - self.inc_lo) * p_env;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let step = inc as u32;
            let mod_val = sine_from_phase(self.phases[1]);
            #[allow(clippy::cast_possible_truncation)]
            let pm =
                (mod_val * (0.18 * self.squeak_amount * p_env) * 4_294_967_296.0) as i32 as u32;
            let fundamental = sine_from_phase(self.phases[0].wrapping_add(pm));
            let harmonic2 = sine_from_phase(self.phases[0].wrapping_mul(2)) * 0.32;
            self.phases[0] = self.phases[0].wrapping_add(step);
            self.phases[1] = self.phases[1].wrapping_add(step.wrapping_mul(3) / 2);
            let squeak = (fundamental + harmonic2) * 0.85 * env;
            let white = self.rng.next_bipolar();
            let click =
                self.band.process(white) * self.noise_level * 0.35 * self.tail_env.process(true);
            let dry_tone = fundamental * self.tone_level * env;
            return (dry_tone * (1.0 - self.squeak_amount) + squeak * self.squeak_amount) + click;
        }
        let tone = sine_from_phase(self.phases[0]);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let step = self.incs[0] as u32;
        self.phases[0] = self.phases[0].wrapping_add(step);
        let tone = tone * self.tone_level * self.body_env.process(true);
        let white = self.rng.next_bipolar();
        let noise = self.band.process(white) * self.noise_level * self.tail_env.process(true);
        tone + noise
    }

    /// 沙锤：**带通白噪声 × 慢起音包络**（颗粒摩擦声的配方近似）。
    #[inline]
    fn shaker(&mut self) -> f32 {
        let white = self.rng.next_bipolar();
        self.band.process(white) * self.body_env.process(true)
    }

    /// 牛铃：**双基频方波 × 带通 × 包络**（与踩镲同分音簇机制，
    #[inline]
    fn cowbell(&mut self) -> f32 {
        let mut sum = 0.0f32;
        for index in 0..2 {
            sum += poly_blep_square(self.phases[index], self.incs[index]);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let step = self.incs[index] as u32;
            self.phases[index] = self.phases[index].wrapping_add(step);
        }
        let filtered = self.band.process(sum * 0.5);
        let env = self.body_env.process(true);
        if self.phonk_amount > 0.0 {
            crate::math::fast_tanh_pade76(self.drive_k * filtered) * self.drive_norm * env
        } else {
            filtered * env
        }
    }
}

/// 边击正弦体的配方混合电平（与军鼓的 tone/noise 同口径：配方常量，
const RIM_TONE_LEVEL: f32 = 0.75;
/// 边击噪声的配方混合电平。
const RIM_NOISE_LEVEL: f32 = 0.55;
/// 边击噪声尾时长占整体 decay 的比例（噪声比木质体先消失）。
const RIM_TAIL_RATIO: f32 = 0.6;

#[cfg(test)]
mod poly_blep_tests {
    use super::*;

    #[test]
    fn poly_blep_square_reduces_sub_fundamental_aliasing_at_high_pitch() {
        // High-pitched phonk cowbell note: 2150 Hz at 48 kHz (non-integer period).
        // Measure energy at an aliased sub-fundamental bin (e.g. 500 Hz) where an ideal
        // square wave has zero energy; PolyBLEP must attenuate foldback substantially.
        let sr = 48_000.0f32;
        let freq = 2150.0f32;
        let inc = increment_for(freq, sr);
        let step = inc as u32;
        let n = 4096usize;
        let mut p_naive = 0u32;
        let mut p_blep = 0u32;
        let mut naive = Vec::with_capacity(n);
        let mut blep = Vec::with_capacity(n);
        for _ in 0..n {
            naive.push(if p_naive < 0x8000_0000 { 1.0 } else { -1.0 });
            blep.push(poly_blep_square(p_blep, inc));
            p_naive = p_naive.wrapping_add(step);
            p_blep = p_blep.wrapping_add(step);
        }
        // Sum Hann-windowed DFT power over sub-fundamental bins [100..1750 Hz]
        // (Hann window removes rectangular leakage from the non-integer-period 2150 Hz fundamental).
        let alias_energy = |sig: &[f32]| -> f32 {
            let mut total = 0.0f32;
            for k in 10..150 {
                let w = core::f32::consts::TAU * k as f32 / n as f32;
                let (mut re, mut im) = (0.0f32, 0.0f32);
                for (i, &x) in sig.iter().enumerate() {
                    let win =
                        0.5 * (1.0 - libm::cosf(core::f32::consts::TAU * i as f32 / n as f32));
                    let xw = x * win;
                    let a = w * i as f32;
                    re += xw * libm::cosf(a);
                    im -= xw * libm::sinf(a);
                }
                total += re * re + im * im;
            }
            total
        };
        let e_naive = alias_energy(&naive);
        let e_blep = alias_energy(&blep);
        assert!(
            e_blep < e_naive * 0.25,
            "PolyBLEP 应显著压低高频方波的基频以下折返混叠能量: blep={e_blep}, naive={e_naive}"
        );
    }
}

#[cfg(test)]
mod clap_clickless_tests {
    use super::Generator;
    use crate::drums::{DrumKitParams, VOICE_CLAP};

    #[test]
    fn clap_burst_retrigger_preserves_continuous_envelope_without_zero_drop() {
        let sr = 48_000.0_f32;
        let mut kit = DrumKitParams::default();
        kit.clap.bursts = 4;
        kit.clap.burst_spacing_s = 0.010; // 480 samples
        kit.clap.burst_decay_s = 0.040; // 远大于间隔，确保重触发时包络仍在较高电平
        kit.clap.attack_s = 0.002;
        let mut clap_gen = Generator::new(VOICE_CLAP, &kit, sr, 7, 1.0, 1.0);
        let spacing = clap_gen.spacing_frames as usize;
        // 推进到第 2 个 burst 边界前 1 帧，记录包络
        for _ in 0..spacing {
            let _ = clap_gen.next();
        }
        let env_before = clap_gen.burst_env.value().max(clap_gen.tail_env.value());
        assert!(env_before > 0.1, "边界前包络应仍在衰减中: {env_before}");
        let _ = clap_gen.next(); // 触发第 2 个 burst
        let env_after = clap_gen.burst_env.value().max(clap_gen.tail_env.value());
        assert!(
            env_after >= env_before,
            "无咔嗒重触发不应跌回 0（before={env_before:.4}, after={env_after:.4}）"
        );
    }
}
