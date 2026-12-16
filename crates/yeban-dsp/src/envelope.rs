//! 声部包络：可覆盖 release 的 ADSR。[ARCH-RT-004] [ARCH-DSP-001]

/// 声部抢占时的快速淡出时间常数 [ARCH-RT-004]。
pub const STEAL_RELEASE_SECONDS: f32 = 0.003;

/// 包络所处阶段。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AdsrStage {
    /// 静默（声部可回收）。
    Idle,
    /// 线性上升段。
    Attack,
    /// 指数下降到 sustain。
    Decay,
    /// 保持。
    Sustain,
    /// 指数下降到静默。
    Release,
}

/// 单声部 ADSR 包络。
#[derive(Clone, Copy, Debug)]
pub struct Adsr {
    stage: AdsrStage,
    value: f32,
    attack_inc: f32,
    decay_coef: f32,
    release_coef: f32,
    attack_s: f32,
    decay_s: f32,
    sustain: f32,
    release_s: f32,
    sample_rate: f32,
    /// 三段系数是否**至少算过一次**。
    computed: bool,
}

impl Adsr {
    /// 构造：48 kHz、A 10 ms / D 200 ms / S 0.8 / R 300 ms（一个安全的默认音色）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            stage: AdsrStage::Idle,
            value: 0.0,
            attack_inc: 1.0,
            decay_coef: 0.0,
            release_coef: 0.0,
            attack_s: 0.01,
            decay_s: 0.2,
            sustain: 0.8,
            release_s: 0.3,
            sample_rate: crate::DEFAULT_SAMPLE_RATE_F32,
            computed: false,
        }
    }

    /// 设置采样率并重算系数。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sample_rate = crate::math::sanitise_sample_rate(sample_rate);
        if !self.computed || sample_rate != self.sample_rate {
            self.sample_rate = sample_rate;
            self.recompute();
        }
    }

    /// 当前采样率。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 更新四段参数（秒 / 秒 / 0..1 / 秒）。
    pub fn set_params(&mut self, attack_s: f32, decay_s: f32, sustain: f32, release_s: f32) {
        let attack_s = if attack_s.is_finite() {
            attack_s.max(0.0)
        } else {
            0.0
        };
        let decay_s = if decay_s.is_finite() {
            decay_s.max(0.0)
        } else {
            0.0
        };
        let sustain = if sustain.is_finite() {
            sustain.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let release_s = if release_s.is_finite() {
            release_s.max(0.0)
        } else {
            0.0
        };
        if !self.computed
            || (attack_s - self.attack_s).abs() > 1e-9
            || (decay_s - self.decay_s).abs() > 1e-9
            || (sustain - self.sustain).abs() > 1e-9
            || (release_s - self.release_s).abs() > 1e-9
        {
            self.attack_s = attack_s;
            self.decay_s = decay_s;
            self.sustain = sustain;
            self.release_s = release_s;
            self.recompute();
        }
    }

    /// 只覆盖 release 时间（声部抢占路径专用；不影响 A/D/S）。
    pub fn set_release(&mut self, release_s: f32) {
        let release_s = if release_s.is_finite() {
            release_s.max(0.0)
        } else {
            0.0
        };
        if !self.computed || (release_s - self.release_s).abs() > 1e-9 {
            self.release_s = release_s;
            self.recompute();
        }
    }

    /// 当前 sustain 电平。
    #[must_use]
    pub const fn sustain(&self) -> f32 {
        self.sustain
    }

    /// 重算三段系数。`attack` 是线性增量，decay/release 是一极点系数。
    fn recompute(&mut self) {
        let sample_rate = self.sample_rate;
        self.attack_inc = if self.attack_s <= 1e-5 {
            1.0
        } else {
            1.0 / (self.attack_s * sample_rate)
        };
        self.decay_coef = time_coefficient(self.decay_s, sample_rate);
        self.release_coef = time_coefficient(self.release_s, sample_rate);
        self.computed = true;
    }

    /// 从静默重新开始（声部回收时调用）。
    pub fn reset(&mut self) {
        self.stage = AdsrStage::Idle;
        self.value = 0.0;
    }

    /// 按键按下：从当前电平（可能是 release 中途）重新进入 attack。
    pub fn gate_on(&mut self) {
        self.stage = AdsrStage::Attack;
    }

    /// 按键松开：进入 release（已是 Idle 则不动）。
    pub fn gate_off(&mut self) {
        if self.stage != AdsrStage::Idle {
            self.stage = AdsrStage::Release;
        }
    }

    /// 声部被抢占：覆盖 release 为 [STEAL_RELEASE_SECONDS] 并立即淡出 [ARCH-RT-004]。
    pub fn start_steal_fade(&mut self) {
        self.set_release(STEAL_RELEASE_SECONDS);
        self.gate_off();
    }

    /// 是否仍在发声（可据此回收声部）。
    #[must_use]
    pub const fn is_active(&self) -> bool {
        !matches!(self.stage, AdsrStage::Idle)
    }

    /// 当前输出电平。
    #[must_use]
    pub const fn value(&self) -> f32 {
        self.value
    }

    /// 当前阶段。
    #[must_use]
    pub const fn stage(&self) -> AdsrStage {
        self.stage
    }

    /// 推进一个样本并返回新的包络值。
    #[inline]
    pub fn process(&mut self, gate: bool) -> f32 {
        if !gate && self.stage != AdsrStage::Idle {
            self.stage = AdsrStage::Release;
        }

        match self.stage {
            AdsrStage::Attack => {
                self.value += self.attack_inc;
                if self.value >= 1.0 {
                    self.value = 1.0;
                    self.stage = AdsrStage::Decay;
                }
            }
            AdsrStage::Decay => {
                self.value = self.sustain + (self.value - self.sustain) * self.decay_coef;
                if (self.value - self.sustain).abs() < 1e-4 {
                    self.value = self.sustain;
                    self.stage = if self.sustain <= 1e-4 {
                        AdsrStage::Idle
                    } else {
                        AdsrStage::Sustain
                    };
                    if self.stage == AdsrStage::Idle {
                        self.value = 0.0;
                    }
                }
            }
            AdsrStage::Sustain => {
                self.value = self.sustain;
            }
            AdsrStage::Release => {
                self.value *= self.release_coef;
                if self.value < 1e-4 {
                    self.value = 0.0;
                    self.stage = AdsrStage::Idle;
                }
            }
            AdsrStage::Idle => {
                self.value = 0.0;
            }
        }
        self.value
    }
}

/// 一极点系数：该段在 `time_s` 秒内走完自身跨度的约 99.8%
fn time_coefficient(time_s: f32, sample_rate: f32) -> f32 {
    /// 6 个时间常数 → `1 − e⁻⁶ ≈ 99.75%`。
    const TIME_CONSTANTS: f32 = 6.0;
    if time_s <= 1e-5 {
        0.0
    } else {
        libm::expf(-TIME_CONSTANTS / (time_s * sample_rate))
    }
}

impl Default for Adsr {
    fn default() -> Self {
        Self::new()
    }
}
