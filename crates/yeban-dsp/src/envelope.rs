//! 声部包络：可覆盖 release 的 ADSR。[ARCH-RT-004] [ARCH-DSP-001]
//!
//! Ported from synth-core (MIT, Copyright (c) 2026 GROOVE SYNTH GS-1 contributors)
//! `src/dsp/adsr.rs`。
//!
//! 用原生 Rust 实现（来源库当年也是这个理由）：引擎需要**每个声部一个**包络实例，
//! 并且 release 必须能被**逐实例覆盖**（声部抢占要给它一段毫秒级的快速淡出），
//! 这是共享参数的包装器表达不了的。算法是"线性 attack + 单极点 decay/release"，
//! 无分配、全程单元测试覆盖。
//!
//! ## 与来源的差异
//!
//! 1. 类型改名为 [`Adsr`] / [`AdsrStage`]（来源叫 `Adsr` / `Stage`，`Stage` 太泛）；
//! 2. 显式补上规范 ID：零 sustain 自终止与抢占淡出分别对应 [ARCH-DSP-001] 与
//!    [ARCH-RT-004]，来源只有散文注释；
//! 3. 新增 [`Adsr::start_steal_fade`] 与 [`STEAL_RELEASE_SECONDS`]，把规范里
//!    "窃取瞬间施加 3ms 快速指数衰减微淡出"这一条**钉在 API 上**，而不是让
//!    每个调用点各自记住那个数字；
//! 4. 来源的 `set_sample_rate`/`set_params` 只接受裸值，夜半版本对退化输入
//!    （`NaN`/负数/`0`）做了钳制，避免系数变成 `NaN` 后整条链路静默死亡。
//!
//! ## 来源回归测试全部保留
//!
//! 尤其是"零 sustain 的声部在按键仍按住时自行结束"与"release 中途重触发要重新
//! 起 attack"——这两条是真实 bug 的化石。

/// 声部抢占时的快速淡出时间常数 [ARCH-RT-004]。
///
/// 规范原文："窃取瞬间对被终止声部强制应用 3ms 快速指数衰减微淡出包络，
/// 彻底杜绝爆音"。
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
///
/// 所有系数在构造期或参数变更时算好：逐样本路径上只有一次乘加或加法 [ARCH-RT-001]。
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
    ///
    /// ⚠ 这个标志是必需的：`Adsr::new()` 的三个系数是**占位值**（`attack_inc = 1.0`、
    /// `decay_coef = 0.0`、`release_coef = 0.0`），要等一次**真的**参数变更才由
    /// [`Adsr::recompute`] 算出来。若去抖门限只比较"请求值 vs 已存值"，那么
    /// **恰好等于构造器里那四个秒值**的请求会被跳过 ⇒ 实例永远停在占位系数上
    ///（10 ms 的起振退化成 1 个样本）。因此第一次入口**无条件**重算，
    /// 之后才走去抖。判据：`envelope::tests::the_first_parameter_request_always_recomputes_the_coefficients`
    /// 与 `polysynth_render::p11_the_four_default_envelope_values_reach_a_new_voice`
    ///（两条都在修复前实测为红）。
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
            sample_rate: 48_000.0,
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
    ///
    /// 只有值真的变化时才重算系数，因此**防御性重复调用是零成本的**。
    /// 负时间钳到 0，sustain 钳到 `0..=1`。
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
    ///
    /// 调用点因此不需要知道"3ms"这个数字，也不会忘记先覆盖再 gate_off 的顺序。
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
    ///
    /// 音符**只能**通过 [`Self::gate_on`] 开始：这防止零 sustain 的声部在按键
    /// 还按着的时候自己重新起 attack（那样会变成无限重触发）。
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
                    // 零 sustain 的声部在 decay 结束时就完成，哪怕键还按着
                    //（拨弦/铃声行为）。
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
///（因此"release = 0.3 s"听起来就是 0.3 s，而不是 3 s）。
///
/// 指数走纯 Rust `libm::expf`，**不用** `f32::exp`：后者的实现来自宿主 libm，
/// 换架构/OS 末位可能不同，会把 L1 的逐位对账变成跨平台假红 `[ARCH-DET-001]`。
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
