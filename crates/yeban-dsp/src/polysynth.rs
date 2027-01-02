//! 双振荡器减法复音合成器（器件化）[ARCH-RT-001, ARCH-RT-004, ARCH-DSP-001, ARCH-DET-001]。

use crate::MIN_SAMPLE_RATE;
use crate::envelope::{Adsr, AdsrStage, STEAL_RELEASE_SECONDS};
use crate::filter::LadderFilter;
use crate::math::exp2;
use crate::oscillator::{HOLLOW, Lfo, LfoWave, WaveRecipe, Wavetable};

/// 一个器件实例的**声部池容量**（复音上限），定长数组的长度。
pub const VOICES_PER_SLOT: usize = 16;

/// `u32` 定点相位小数归一化因子（`1 / 2³²`），用于全精度 Hermite4 插值。
const INV_PHASE_ONE_F32: f32 = 1.0 / 4_294_967_296.0;

/// 一周期对应的定点相位数（`2³²`）。
const PHASE_ONE: f64 = 4_294_967_296.0;

/// 失谐的上界（音分）：±4 个八度。超出即钳制，非有限值按 0 取。
const MAX_DETUNE_CENTS: f32 = 4_800.0;

/// ⭐ **音高更新网格的步长（音符局部样本数）** —— `#311b`。
pub const PITCH_UPDATE_SAMPLES: u64 = 64;

/// ⭐ **全局 LFO 的调制网格步长（绝对样本数）** —— `T-FIX-277`.
pub const LFO_UPDATE_SAMPLES: u64 = 64;

/// 滤波器包络深度的上限（**八度**；⭐ `T-FIX-276`）：`cutoff × 2^(depth × 包络)`
pub const MAX_FILTER_ENV_DEPTH_OCTAVES: f32 = 4.0;

/// ⭐ **全局 LFO 的调制目标**（`T-FIX-277`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LfoTarget {
    /// 音高：`cents = lfo_depth × LFO 值`，经 [`OscState::bend_to`] 改相位增量。
    Pitch,
    /// 振幅：单极性衰减律 `1 − lfo_depth × (1 − LFO 值) / 2`（`0..=1`，缺省 `lfo_depth=0` 为 1）：
    /// 只在 `[1−depth, 1]` 内压幅，不产生任何增益抬升；`depth=1` 时谷值完全静音。
    Amplitude,
    /// 截止频率：`cutoff × 2^(lfo_depth × LFO 值)`，经声部滤波器重配置。
    Cutoff,
}

impl LfoTarget {
    /// 按**设备参数下标**取目标（⭐ `T-FIX-277`：与 [`LfoWave::from_index`]
    #[must_use]
    pub const fn from_index(index: u8) -> Self {
        match index {
            0 => Self::Pitch,
            1 => Self::Amplitude,
            _ => Self::Cutoff,
        }
    }
}

/// 单条振荡器支路的设置（[`PolySynthParams`] 的一半）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OscSettings {
    table: usize,
    level: f32,
    detune_cents: f32,
}

impl OscSettings {
    /// 构造：`table` 是 [`PolySynthTables`] 里的波表下标（取值时按库长度钳制），
    #[must_use]
    pub const fn new(table: usize, level: f32, detune_cents: f32) -> Self {
        let level = if level.is_finite() {
            if level < 0.0 {
                0.0
            } else if level > 1.0 {
                1.0
            } else {
                level
            }
        } else {
            1.0
        };
        let detune_cents = if detune_cents.is_finite() {
            if detune_cents < -MAX_DETUNE_CENTS {
                -MAX_DETUNE_CENTS
            } else if detune_cents > MAX_DETUNE_CENTS {
                MAX_DETUNE_CENTS
            } else {
                detune_cents
            }
        } else {
            0.0
        };
        Self {
            table,
            level,
            detune_cents,
        }
    }

    /// **关掉**这条支路（`level = 0`）。
    #[must_use]
    pub const fn off() -> Self {
        Self {
            table: 0,
            level: 0.0,
            detune_cents: 0.0,
        }
    }

    /// 波表下标（按库长度钳制后才生效）。
    #[must_use]
    pub const fn table(&self) -> usize {
        self.table
    }

    /// 电平（`0.0` = 关）。
    #[must_use]
    pub const fn level(&self) -> f32 {
        self.level
    }

    /// 失谐（音分）。
    #[must_use]
    pub const fn detune_cents(&self) -> f32 {
        self.detune_cents
    }

    /// 这条支路是否参与发声（`level != 0`）。
    #[must_use]
    pub const fn is_on(&self) -> bool {
        self.level != 0.0
    }
}

impl Default for OscSettings {
    /// 默认：`table 0`、满电平、不失谐。
    fn default() -> Self {
        Self::new(0, 1.0, 0.0)
    }
}

/// 器件的**静态参数**：双振荡器 + 声部低通 + 振幅包络 + 全局 LFO（⭐ `T-FIX-277`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PolySynthParams {
    osc1: OscSettings,
    osc2: OscSettings,
    cutoff_hz: f32,
    resonance: f32,
    drive: f32,
    filter_bypass: bool,
    attack_s: f32,
    decay_s: f32,
    sustain: f32,
    release_s: f32,
    /// ⭐ 全局 LFO 的波形（`T-FIX-277`）。
    lfo_wave: LfoWave,
    /// ⭐ 全局 LFO 的速率（Hz；`T-FIX-277`）。
    lfo_rate_hz: f32,
    /// ⭐ 全局 LFO 的深度（`T-FIX-277`；量纲按目标解释，见 [`Self::with_lfo`]）。
    lfo_depth: f32,
    /// ⭐ 全局 LFO 的调制目标（`T-FIX-277`）。
    lfo_target: LfoTarget,
    /// ⭐ 滤波器包络的时间常数与电平（`T-FIX-276`；秒 / 秒 / 0..1 / 秒）。
    filter_env_attack_s: f32,
    /// ⭐ 滤波器包络的衰减时间（秒；`T-FIX-276`）。
    filter_env_decay_s: f32,
    /// ⭐ 滤波器包络的延音电平（0..1；`T-FIX-276`）。
    filter_env_sustain: f32,
    /// ⭐ 滤波器包络的释放时间（秒；`T-FIX-276`）。
    filter_env_release_s: f32,
    /// ⭐ 滤波器包络的深度（**八度**；`T-FIX-276`）：cutoff 乘 `2^(depth × 包络)`。
    filter_env_depth: f32,
    /// 滑音 / Portamento 时间常数（秒，`0.0..=2.0`；`0.0` = 关闭，零开销）。
    glide_s: f32,
    /// FM 相位调制深度（rad，`0.0..=8.0`；`0.0` = 关闭，零开销）。
    fm_amount: f32,
    /// FM 调制器频率比（相对载波基频，`0.5..=16.0`；缺省 `2.0`）。
    fm_ratio: f32,
    /// 力度 → 滤波器截止频率调制深度（八度，`0.0..=4.0`；`0.0` = 关闭）。
    vel_to_cutoff: f32,
    /// 键位追踪 → 滤波器截止频率系数（`0.0..=1.0`，围绕中央 C；`0.0` = 关闭）。
    key_track: f32,
}

impl PolySynthParams {
    /// 默认参数：单振荡器（`osc2` 关）、滤波器**旁通**、最小可用包络。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            osc1: OscSettings::new(0, 1.0, 0.0),
            osc2: OscSettings::off(),
            cutoff_hz: TONE_BYPASS_CUTOFF_HZ,
            resonance: 0.0,
            drive: 0.0,
            filter_bypass: true,
            attack_s: DEFAULT_ATTACK_SECONDS,
            decay_s: DEFAULT_DECAY_SECONDS,
            sustain: DEFAULT_SUSTAIN,
            release_s: DEFAULT_RELEASE_SECONDS,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: DEFAULT_LFO_RATE_HZ,
            lfo_depth: DEFAULT_LFO_DEPTH,
            lfo_target: LfoTarget::Pitch,
            filter_env_attack_s: 0.0,
            filter_env_decay_s: 0.0,
            filter_env_sustain: 1.0,
            filter_env_release_s: 0.0,
            filter_env_depth: 0.0,
            glide_s: 0.0,
            fm_amount: 0.0,
            fm_ratio: 2.0,
            vel_to_cutoff: 0.0,
            key_track: 0.0,
        }
    }

    /// 设置两条振荡器支路。
    #[must_use]
    pub const fn with_oscillators(mut self, osc1: OscSettings, osc2: OscSettings) -> Self {
        self.osc1 = osc1;
        self.osc2 = osc2;
        self
    }

    /// 设置声部低通（三个旋钮 + 旁通）。
    #[must_use]
    pub fn with_filter(mut self, cutoff_hz: f32, resonance: f32, drive: f32, bypass: bool) -> Self {
        self.cutoff_hz = if cutoff_hz.is_finite() {
            cutoff_hz
        } else {
            DEFAULT_CUTOFF_HZ
        };
        self.resonance = if resonance.is_finite() {
            resonance.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.drive = if drive.is_finite() {
            drive.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.filter_bypass = bypass;
        self
    }

    /// 设置振幅包络（秒 / 秒 / 0..1 / 秒）。
    #[must_use]
    pub fn with_envelope(
        mut self,
        attack_s: f32,
        decay_s: f32,
        sustain: f32,
        release_s: f32,
    ) -> Self {
        self.attack_s = positive_or(attack_s, DEFAULT_ATTACK_SECONDS);
        self.decay_s = positive_or(decay_s, DEFAULT_DECAY_SECONDS);
        self.sustain = if sustain.is_finite() {
            sustain.clamp(0.0, 1.0)
        } else {
            DEFAULT_SUSTAIN
        };
        self.release_s = positive_or(release_s, DEFAULT_RELEASE_SECONDS);
        self
    }

    /// 设置全局 LFO（⭐ `T-FIX-277`）。
    #[must_use]
    pub fn with_lfo(mut self, wave: LfoWave, rate_hz: f32, depth: f32, target: LfoTarget) -> Self {
        self.lfo_wave = wave;
        self.lfo_rate_hz = if rate_hz.is_finite() {
            rate_hz.clamp(0.0, 100.0)
        } else {
            DEFAULT_LFO_RATE_HZ
        };
        self.lfo_depth = if depth.is_finite() {
            depth.clamp(0.0, 1200.0)
        } else {
            DEFAULT_LFO_DEPTH
        };
        self.lfo_target = target;
        self
    }

    /// 设置**滤波器包络**（⭐ `T-FIX-276`）：四个时间/电平 + 深度。
    #[must_use]
    pub fn with_filter_env(
        mut self,
        attack_s: f32,
        decay_s: f32,
        sustain: f32,
        release_s: f32,
        depth: f32,
    ) -> Self {
        self.filter_env_attack_s = positive_or(attack_s, DEFAULT_ATTACK_SECONDS);
        self.filter_env_decay_s = positive_or(decay_s, DEFAULT_DECAY_SECONDS);
        self.filter_env_sustain = if sustain.is_finite() {
            sustain.clamp(0.0, 1.0)
        } else {
            DEFAULT_SUSTAIN
        };
        self.filter_env_release_s = positive_or(release_s, DEFAULT_RELEASE_SECONDS);
        self.filter_env_depth = if depth.is_finite() && depth >= 0.0 {
            depth.min(MAX_FILTER_ENV_DEPTH_OCTAVES)
        } else {
            0.0
        };
        self
    }

    /// 滤波器包络的起振时间（秒；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_attack_s(&self) -> f32 {
        self.filter_env_attack_s
    }

    /// 滤波器包络的衰减时间（秒；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_decay_s(&self) -> f32 {
        self.filter_env_decay_s
    }

    /// 滤波器包络的延音电平（0..1；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_sustain(&self) -> f32 {
        self.filter_env_sustain
    }

    /// 滤波器包络的释放时间（秒；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_release_s(&self) -> f32 {
        self.filter_env_release_s
    }

    /// 滤波器包络的深度（八度；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_depth(&self) -> f32 {
        self.filter_env_depth
    }

    /// 设置滑音 / Portamento 时间常数（秒，钳制到 `0.0..=2.0`；`0.0` 关闭）。
    #[must_use]
    pub fn with_glide(mut self, glide_s: f32) -> Self {
        self.glide_s = if glide_s.is_finite() && glide_s > 0.0 {
            glide_s.clamp(0.0, 2.0)
        } else {
            0.0
        };
        self
    }

    /// 当前滑音时间常数（秒）。
    #[must_use]
    pub const fn glide_s(&self) -> f32 {
        self.glide_s
    }

    /// 设置 2-op FM 相位调制深度（rad，`0.0..=8.0`）与调制器频率比（`0.5..=16.0`）。
    #[must_use]
    pub fn with_fm(mut self, fm_amount: f32, fm_ratio: f32) -> Self {
        self.fm_amount = if fm_amount.is_finite() && fm_amount > 0.0 {
            fm_amount.clamp(0.0, 8.0)
        } else {
            0.0
        };
        self.fm_ratio = if fm_ratio.is_finite() && fm_ratio > 0.0 {
            fm_ratio.clamp(0.5, 16.0)
        } else {
            2.0
        };
        self
    }

    /// FM 调制深度（rad）。
    #[must_use]
    pub const fn fm_amount(&self) -> f32 {
        self.fm_amount
    }

    /// FM 调制器频率比。
    #[must_use]
    pub const fn fm_ratio(&self) -> f32 {
        self.fm_ratio
    }

    /// 设置力度到截止频率（八度，`0.0..=4.0`）与键位追踪（`0.0..=1.0`）。
    #[must_use]
    pub fn with_filter_tracking(mut self, vel_to_cutoff: f32, key_track: f32) -> Self {
        self.vel_to_cutoff = if vel_to_cutoff.is_finite() && vel_to_cutoff > 0.0 {
            vel_to_cutoff.clamp(0.0, 4.0)
        } else {
            0.0
        };
        self.key_track = if key_track.is_finite() && key_track > 0.0 {
            key_track.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }

    /// 力度到截止频率系数（八度）。
    #[must_use]
    pub const fn vel_to_cutoff(&self) -> f32 {
        self.vel_to_cutoff
    }

    /// 键位追踪系数（0..=1）。
    #[must_use]
    pub const fn key_track(&self) -> f32 {
        self.key_track
    }

    /// 振荡器 1 的设置。
    #[must_use]
    pub const fn osc1(&self) -> OscSettings {
        self.osc1
    }

    /// 振荡器 2 的设置。
    #[must_use]
    pub const fn osc2(&self) -> OscSettings {
        self.osc2
    }

    /// 低通截止频率 (Hz)。
    #[must_use]
    pub const fn cutoff_hz(&self) -> f32 {
        self.cutoff_hz
    }

    /// 低通共振（0..1 旋钮值）。
    #[must_use]
    pub const fn resonance(&self) -> f32 {
        self.resonance
    }

    /// 低通驱动（0..1 旋钮值）。
    #[must_use]
    pub const fn drive(&self) -> f32 {
        self.drive
    }

    /// 低通是否旁通。
    #[must_use]
    pub const fn filter_bypass(&self) -> bool {
        self.filter_bypass
    }

    /// 起振时间（秒）。
    #[must_use]
    pub const fn attack_s(&self) -> f32 {
        self.attack_s
    }

    /// 衰减时间（秒）。
    #[must_use]
    pub const fn decay_s(&self) -> f32 {
        self.decay_s
    }

    /// 延音电平（0..1）。
    #[must_use]
    pub const fn sustain(&self) -> f32 {
        self.sustain
    }

    /// 释放时间（秒）。
    #[must_use]
    pub const fn release_s(&self) -> f32 {
        self.release_s
    }

    /// 全局 LFO 的波形（⭐ `T-FIX-277`）。
    #[must_use]
    pub const fn lfo_wave(&self) -> LfoWave {
        self.lfo_wave
    }

    /// 全局 LFO 的速率（Hz；⭐ `T-FIX-277`）。
    #[must_use]
    pub const fn lfo_rate_hz(&self) -> f32 {
        self.lfo_rate_hz
    }

    /// 全局 LFO 的深度（⭐ `T-FIX-277`；量纲按目标解释，见 [`Self::with_lfo`]）。
    #[must_use]
    pub const fn lfo_depth(&self) -> f32 {
        self.lfo_depth
    }

    /// 全局 LFO 的调制目标（⭐ `T-FIX-277`）。
    #[must_use]
    pub const fn lfo_target(&self) -> LfoTarget {
        self.lfo_target
    }
}

impl PolySynthParams {
    /// TB-303 经典酸味低音（`FACTORY_RECIPES` 锯齿波 #6 + 高共振阶梯滤波 + 强滤波包络 + 滑音）。
    #[must_use]
    pub const fn acid_303() -> Self {
        Self {
            osc1: OscSettings::new(6, 1.0, 0.0),
            osc2: OscSettings::off(),
            cutoff_hz: 520.0,
            resonance: 0.76,
            drive: 0.62,
            filter_bypass: false,
            attack_s: 0.002,
            decay_s: 0.24,
            sustain: 0.24,
            release_s: 0.06,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: 2.0,
            lfo_depth: 0.0,
            lfo_target: LfoTarget::Cutoff,
            filter_env_attack_s: 0.001,
            filter_env_decay_s: 0.20,
            filter_env_sustain: 0.08,
            filter_env_release_s: 0.05,
            filter_env_depth: 3.8,
            glide_s: 0.055,
            fm_amount: 0.0,
            fm_ratio: 2.0,
            vel_to_cutoff: 2.2,
            key_track: 0.4,
        }
    }

    /// Drum & Bass / Dubstep / UKG 标志性双锯齿失谐 Reese Bass（`FACTORY_RECIPES` 锯齿波 #6）。
    #[must_use]
    pub const fn reese_bass() -> Self {
        Self {
            osc1: OscSettings::new(6, 0.8, -14.0),
            osc2: OscSettings::new(6, 0.8, 14.0),
            cutoff_hz: 820.0,
            resonance: 0.28,
            drive: 0.48,
            filter_bypass: false,
            attack_s: 0.012,
            decay_s: 0.3,
            sustain: 0.85,
            release_s: 0.18,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: 0.45,
            lfo_depth: 0.35,
            lfo_target: LfoTarget::Cutoff,
            filter_env_attack_s: 0.02,
            filter_env_decay_s: 0.4,
            filter_env_sustain: 0.4,
            filter_env_release_s: 0.2,
            filter_env_depth: 1.0,
            glide_s: 0.08,
            fm_amount: 0.0,
            fm_ratio: 2.0,
            vel_to_cutoff: 0.8,
            key_track: 0.2,
        }
    }

    /// Progressive House / Trap 明亮宽广 Supersaw Lead（双失谐锯齿波 #6 + 细微音高颤音）。
    #[must_use]
    pub const fn supersaw_lead() -> Self {
        Self {
            osc1: OscSettings::new(6, 0.75, -10.0),
            osc2: OscSettings::new(6, 0.75, 10.0),
            cutoff_hz: 5200.0,
            resonance: 0.18,
            drive: 0.15,
            filter_bypass: false,
            attack_s: 0.008,
            decay_s: 0.25,
            sustain: 0.78,
            release_s: 0.32,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: 5.5,
            lfo_depth: 6.0,
            lfo_target: LfoTarget::Pitch,
            filter_env_attack_s: 0.005,
            filter_env_decay_s: 0.35,
            filter_env_sustain: 0.5,
            filter_env_release_s: 0.25,
            filter_env_depth: 1.4,
            glide_s: 0.02,
            fm_amount: 0.0,
            fm_ratio: 2.0,
            vel_to_cutoff: 1.2,
            key_track: 0.5,
        }
    }

    /// Lo-fi Hip-Hop / R&B 温暖电钢（正弦波 #5 + 玻璃钟琴 #4 + 磁带微颤音 + 柔和低通）。
    #[must_use]
    pub const fn lofi_rhodes() -> Self {
        Self {
            osc1: OscSettings::new(5, 0.85, 0.0),
            osc2: OscSettings::new(4, 0.25, 4.0),
            cutoff_hz: 2100.0,
            resonance: 0.12,
            drive: 0.12,
            filter_bypass: false,
            attack_s: 0.006,
            decay_s: 0.9,
            sustain: 0.32,
            release_s: 0.45,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: 3.6,
            lfo_depth: 9.0,
            lfo_target: LfoTarget::Pitch,
            filter_env_attack_s: 0.004,
            filter_env_decay_s: 0.55,
            filter_env_sustain: 0.15,
            filter_env_release_s: 0.3,
            filter_env_depth: 1.5,
            glide_s: 0.0,
            fm_amount: 0.50,
            fm_ratio: 2.0,
            vel_to_cutoff: 1.4,
            key_track: 0.3,
        }
    }

    /// Phonk 金属 FM 钟声/牛铃旋律音色（方波 #7 + 金属波 #3 + 非谐波 FM）。
    #[must_use]
    pub const fn phonk_bell() -> Self {
        Self {
            osc1: OscSettings::new(7, 0.95, 0.0),
            osc2: OscSettings::new(3, 0.50, 7.0),
            cutoff_hz: 4800.0,
            resonance: 0.28,
            drive: 0.58,
            filter_bypass: false,
            attack_s: 0.001,
            decay_s: 0.36,
            sustain: 0.0,
            release_s: 0.20,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: 1.0,
            lfo_depth: 0.0,
            lfo_target: LfoTarget::Cutoff,
            filter_env_attack_s: 0.001,
            filter_env_decay_s: 0.18,
            filter_env_sustain: 0.0,
            filter_env_release_s: 0.12,
            filter_env_depth: 2.0,
            glide_s: 0.0,
            fm_amount: 2.4,
            fm_ratio: 1.414,
            vel_to_cutoff: 1.0,
            key_track: 0.2,
        }
    }

    /// G-Funk 西海岸标志性高音滑音主奏（正弦 #5 + 三角 #8 + 单音 Portamento + 颤音）。
    #[must_use]
    pub const fn g_funk_lead() -> Self {
        Self {
            osc1: OscSettings::new(5, 1.0, 0.0),
            osc2: OscSettings::new(8, 0.35, 4.0),
            cutoff_hz: 4_200.0,
            resonance: 0.18,
            drive: 0.12,
            filter_bypass: false,
            attack_s: 0.008,
            decay_s: 0.25,
            sustain: 0.85,
            release_s: 0.14,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: 5.4,
            lfo_depth: 12.0,
            lfo_target: LfoTarget::Pitch,
            filter_env_attack_s: 0.01,
            filter_env_decay_s: 0.2,
            filter_env_sustain: 0.6,
            filter_env_release_s: 0.15,
            filter_env_depth: 0.5,
            glide_s: 0.095,
            fm_amount: 0.0,
            fm_ratio: 2.0,
            vel_to_cutoff: 0.6,
            key_track: 0.5,
        }
    }

    /// Ambient / New Age / Cloud Rap 慢起音氛围铺底（三角 #8 + 人声共振峰 #2 + LFO 滤波呼吸）。
    #[must_use]
    pub const fn ambient_pad() -> Self {
        Self {
            osc1: OscSettings::new(8, 0.85, -6.0),
            osc2: OscSettings::new(2, 0.45, 7.0),
            cutoff_hz: 1_850.0,
            resonance: 0.15,
            drive: 0.08,
            filter_bypass: false,
            attack_s: 0.85,
            decay_s: 1.2,
            sustain: 0.78,
            release_s: 1.4,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: 0.28,
            lfo_depth: 0.35,
            lfo_target: LfoTarget::Cutoff,
            filter_env_attack_s: 0.9,
            filter_env_decay_s: 1.4,
            filter_env_sustain: 0.5,
            filter_env_release_s: 1.2,
            filter_env_depth: 1.2,
            glide_s: 0.04,
            fm_amount: 0.0,
            fm_ratio: 2.0,
            vel_to_cutoff: 0.5,
            key_track: 0.3,
        }
    }

    /// Shoegaze / Rage 失真宽广音墙（双失谐锯齿 #6 + 高饱和驱动 + 梦幻慢颤音）。
    #[must_use]
    pub const fn shoegaze_wall() -> Self {
        Self {
            osc1: OscSettings::new(6, 1.0, -14.0),
            osc2: OscSettings::new(6, 0.95, 14.0),
            cutoff_hz: 5_200.0,
            resonance: 0.22,
            drive: 0.58,
            filter_bypass: false,
            attack_s: 0.035,
            decay_s: 0.4,
            sustain: 0.88,
            release_s: 0.55,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: 0.75,
            lfo_depth: 14.0,
            lfo_target: LfoTarget::Pitch,
            filter_env_attack_s: 0.02,
            filter_env_decay_s: 0.45,
            filter_env_sustain: 0.65,
            filter_env_release_s: 0.4,
            filter_env_depth: 1.0,
            glide_s: 0.0,
            fm_amount: 0.0,
            fm_ratio: 2.0,
            vel_to_cutoff: 0.8,
            key_track: 0.4,
        }
    }

    /// Synthwave / Disco / Post-Punk 80 年代模拟锯齿弹拨贝斯（锯齿 #6 + 方波 #7 + 紧实滤波包络）。
    #[must_use]
    pub const fn synthwave_bass() -> Self {
        Self {
            osc1: OscSettings::new(6, 1.0, -3.0),
            osc2: OscSettings::new(7, 0.55, 3.0),
            cutoff_hz: 680.0,
            resonance: 0.32,
            drive: 0.42,
            filter_bypass: false,
            attack_s: 0.002,
            decay_s: 0.26,
            sustain: 0.36,
            release_s: 0.08,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: 2.0,
            lfo_depth: 0.0,
            lfo_target: LfoTarget::Cutoff,
            filter_env_attack_s: 0.001,
            filter_env_decay_s: 0.16,
            filter_env_sustain: 0.12,
            filter_env_release_s: 0.08,
            filter_env_depth: 2.8,
            glide_s: 0.0,
            fm_amount: 0.0,
            fm_ratio: 2.0,
            vel_to_cutoff: 1.4,
            key_track: 0.35,
        }
    }

    /// 按曲风预设名查找招牌合成器音色。
    #[must_use]
    pub fn from_genre_preset(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "acid_303" | "303" => Some(Self::acid_303()),
            "reese_bass" | "reese" => Some(Self::reese_bass()),
            "supersaw_lead" | "supersaw" => Some(Self::supersaw_lead()),
            "lofi_rhodes" | "rhodes" => Some(Self::lofi_rhodes()),
            "phonk_bell" | "cowbell" => Some(Self::phonk_bell()),
            "g_funk_lead" | "gfunk" => Some(Self::g_funk_lead()),
            "ambient_pad" | "pad" => Some(Self::ambient_pad()),
            "shoegaze_wall" | "shoegaze" => Some(Self::shoegaze_wall()),
            "synthwave_bass" | "synthwave" => Some(Self::synthwave_bass()),
            _ => None,
        }
    }
}

impl Default for PolySynthParams {
    fn default() -> Self {
        Self::new()
    }
}

/// 滤波旁通时的截止频率（Hz）。它不参与声音，只让字段在任何状态下都有确定值
const TONE_BYPASS_CUTOFF_HZ: f32 = 20_000.0;

/// 非有限截止频率的退回值（Hz）。
const DEFAULT_CUTOFF_HZ: f32 = 12_000.0;

/// 默认起振（秒）：5 ms 不咔哒。
const DEFAULT_ATTACK_SECONDS: f32 = 0.005;
/// 默认衰减（秒）：80 ms 衰减到延音。
const DEFAULT_DECAY_SECONDS: f32 = 0.08;
/// 默认延音电平。
const DEFAULT_SUSTAIN: f32 = 0.7;
/// 默认释放（秒）：50 ms 让"音符终点"在判据里可界。
const DEFAULT_RELEASE_SECONDS: f32 = 0.05;

/// 默认 LFO 速率（Hz；⭐ `T-FIX-277`）：`5.0` 是常见的颤音速率。
const DEFAULT_LFO_RATE_HZ: f32 = 5.0;
/// 默认 LFO 深度（⭐ `T-FIX-277`）：`0.0` = 关掉调制。
const DEFAULT_LFO_DEPTH: f32 = 0.0;

/// 非有限或非正值退回默认值。
#[must_use]
fn positive_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}

/// **波形库**：`PolySynth` 逐样本只读的一组 mip 波表。
#[derive(Clone, Debug)]
pub struct PolySynthTables {
    tables: Vec<Wavetable>,
}

impl PolySynthTables {
    /// 按配方列表建库（**构造期**；会分配，绝不在实时路径上调用）。
    #[must_use]
    pub fn from_recipes(recipes: &[WaveRecipe]) -> Self {
        let tables: Vec<Wavetable> = if recipes.is_empty() {
            vec![Wavetable::from_recipe(HOLLOW)]
        } else {
            recipes
                .iter()
                .map(|recipe| Wavetable::from_recipe(recipe))
                .collect()
        };
        Self { tables }
    }

    /// 库里的波表张数（恒 ≥ 1）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.tables.len()
    }

    /// 库是否为空（恒为 `false`；存在只为满足 `len`/`is_empty` 配对约定）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    /// 某张表的 mip 级数（诊断用）。
    #[must_use]
    pub fn level_count(&self, table: usize) -> usize {
        self.wavetable(table).level_count()
    }

    /// 某个回放频率在某张表上应选的 mip 级号（越界下标钳到最后一张表）。
    #[must_use]
    pub fn level_for(&self, table: usize, freq_hz: f32, sample_rate: f32) -> usize {
        self.wavetable(table).level_for(freq_hz, sample_rate)
    }

    /// 只读访问某张表某一级的原始采样（离线分析与判据用）。
    #[must_use]
    pub fn samples(&self, table: usize, level: usize) -> &[f32] {
        self.wavetable(table).level_samples(level)
    }

    /// 越界下标钳制（`tables` 恒非空 ⇒ 不会 panic）。
    #[must_use]
    fn wavetable(&self, table: usize) -> &Wavetable {
        &self.tables[table.min(self.tables.len().saturating_sub(1))]
    }
}

/// 一次**音符触发请求**（构造期或控制侧组装；实时侧只读）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteEvent {
    start_sample: u64,
    end_sample: u64,
    freq_hz: f32,
    gain: f32,
    /// ⭐ 音高形状下标（`#311b`）；[`NO_PITCH_SHAPE`] = 无。
    pitch_shape: u16,
    /// MIDI / MPE 通道（`0..=15`，默认 `0`）。
    channel: u8,
}

/// ⭐ **没有音高形状**（`#311b`）：`NoteEvent::new` 的默认值，也是空槽声部的哨兵。
pub const NO_PITCH_SHAPE: u16 = u16::MAX;

impl NoteEvent {
    /// 组装一次触发请求。非有限 `gain` ⇒ `0.0`（绝不把 `NaN` 灌进声部）。
    #[must_use]
    pub fn new(start_sample: u64, end_sample: u64, freq_hz: f32, gain: f32) -> Self {
        Self {
            start_sample,
            end_sample,
            freq_hz,
            gain: if gain.is_finite() { gain } else { 0.0 },
            pitch_shape: NO_PITCH_SHAPE,
            channel: 0,
        }
    }

    /// 指定本音符所属 MIDI / MPE 通道（`0..=15`）。
    #[must_use]
    pub const fn with_channel(mut self, channel: u8) -> Self {
        self.channel = channel & 0x0F;
        self
    }

    /// 本音符所属 MIDI / MPE 通道（`0..=15`）。
    #[must_use]
    pub const fn channel(&self) -> u8 {
        self.channel
    }

    /// ⭐ 给本音符挂一个**音高形状下标**（`#311b`；构造期/控制侧调用）。
    #[must_use]
    pub const fn with_pitch_shape(mut self, shape: u16) -> Self {
        self.pitch_shape = shape;
        self
    }

    /// ⭐ 本音符的音高形状下标（[`NO_PITCH_SHAPE`] = 无）。
    #[must_use]
    pub const fn pitch_shape(&self) -> u16 {
        self.pitch_shape
    }

    /// 起点（绝对样本位置）。
    #[must_use]
    pub const fn start_sample(&self) -> u64 {
        self.start_sample
    }

    /// 终点（绝对样本位置，开区间）。
    #[must_use]
    pub const fn end_sample(&self) -> u64 {
        self.end_sample
    }

    /// 回放频率 (Hz)。
    #[must_use]
    pub const fn freq_hz(&self) -> f32 {
        self.freq_hz
    }

    /// 逐样本增益。
    #[must_use]
    pub const fn gain(&self) -> f32 {
        self.gain
    }
}

/// 相位增量：`freq_hz / sample_rate` 的一周期 = `2³²` 定标。
#[must_use]
pub fn phase_increment(freq_hz: f32, sample_rate: f32) -> u32 {
    let sample_rate = if sample_rate.is_finite() && sample_rate >= 1.0 {
        f64::from(sample_rate)
    } else {
        crate::DEFAULT_SAMPLE_RATE_F64
    };
    let freq_hz = if freq_hz.is_finite() {
        f64::from(freq_hz).max(0.0)
    } else {
        0.0
    };
    let increment = (freq_hz / sample_rate * PHASE_ONE).round();
    if !increment.is_finite() || increment < 1.0 {
        return 1;
    }
    if increment >= f64::from(u32::MAX) {
        return u32::MAX;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let increment = increment as u32;
    increment.max(1)
}

/// 窃取淡出的帧数：`STEAL_RELEASE_SECONDS`（3 ms）× 采样率。
#[must_use]
pub fn steal_fade_frames_for(sample_rate: f32) -> u32 {
    if !sample_rate.is_finite() || sample_rate <= 0.0 {
        return 1;
    }
    let frames = (STEAL_RELEASE_SECONDS * sample_rate).round();
    if !frames.is_finite() || frames <= 0.0 {
        return 1;
    }
    if frames >= 0.5 * sample_rate {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let capped = (0.5 * sample_rate) as u32;
        return capped.max(1);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let frames = frames as u32;
    frames.max(1)
}

/// 一条振荡器支路的逐声部状态。
#[derive(Clone, Copy, Debug)]
struct OscState {
    /// 整数相位（一周期 = `2³²`）。
    phase: u32,
    /// 每样本相位增量。
    inc: u32,
    /// 波表下标。
    table: usize,
    /// mip 级（触发时由频率选出）。
    level: usize,
    /// 这一支路的**回放频率**（Hz）＝ `NoteEvent::freq_hz × 失谐比`。
    level_freq: f32,
    /// 逐样本增益（= `OscSettings::level`）。
    gain: f32,
}

impl OscState {
    const IDLE: Self = Self {
        phase: 0,
        inc: 1,
        table: 0,
        level: 0,
        level_freq: 0.0,
        gain: 0.0,
    };

    /// 把本支路的**采样率相关量**重算到 `sample_rate`。
    fn retune(&mut self, sample_rate: f32) {
        self.inc = phase_increment(self.level_freq, sample_rate);
        self.level = crate::oscillator::level_for_freq(self.level_freq, sample_rate);
    }

    /// ⭐ 把本支路**弯到 `cents` 音分**（`#311b`；控制率调用，每
    fn bend_to(&mut self, cents: f32, sample_rate: f32) {
        let ratio = crate::math::exp2(cents / 1_200.0);
        if !(ratio.is_finite() && ratio > 0.0) {
            return;
        }
        let freq = self.level_freq * ratio;
        self.inc = phase_increment(freq, sample_rate);
        self.level = crate::oscillator::level_for_freq(freq, sample_rate);
    }
}

/// 一个**已挂起**的新音符：窃取淡出走完的那一帧才启用。
#[derive(Clone, Copy, Debug)]
struct PendingNote {
    start_sample: u64,
    channel: u8,
    end_sample: u64,
    gain: f32,
    /// ⭐ **请求频率**（＝ `NoteEvent::freq_hz`，⭐ 不带失谐）⇒ 供 [`PolySynth::note_off`]
    freq_hz: f32,
    osc1: OscState,
    osc2: OscState,
    /// 新音符的包络：由 [`PolySynth::env_for`] 在 `note_on` 里造好（已 `gate_on`、
    env: Adsr,
    /// ⭐ 新音符的**滤波器包络**（`T-FIX-276`）：与 `env` 同一帧 `gate_on`，
    filter_env: Adsr,
    /// 初始滑音偏移（音分；`0.0` 表示无滑音）。
    glide_cents: f32,
    /// FM 调制器相位增量（rad/sample）。
    mod_inc: f32,
    /// 本声部经力度与键位追踪修正后的基准截止频率（Hz）。
    base_cutoff_hz: f32,
}

/// 一个声部的全部状态。
#[derive(Clone, Copy, Debug)]
struct PolyVoice {
    active: bool,
    osc1: OscState,
    osc2: OscState,
    /// 逐样本增益（力度 × 轨道音量，构造期算好）。
    gain: f32,
    /// ⭐ **请求频率**（触发时记下）⇒ [`PolySynth::note_off`] 按它配对。
    freq_hz: f32,
    /// 起点（绝对样本位置）。
    start_sample: u64,
    /// 终点（绝对样本位置）。
    end_sample: u64,
    env: Adsr,
    /// ⭐ 声部的**滤波器包络**（`T-FIX-276`）：与 `env` 同一帧 `gate_on/gate_off`；
    filter_env: Adsr,
    /// 声部级四极低通（旁通时**不**被调用）。
    filter: LadderFilter,
    /// 本声部是否处于"窃取淡出"窗口内（>0 表示还剩多少帧）。
    fade_remaining: u32,
    /// 是否有**已挂起的新音符**（淡出走完立刻起音）。
    pending: Option<PendingNote>,
    /// ⭐ 挂起音符的**请求频率**（＝ [`PendingNote::freq_hz`]）：窃取那一刻从
    pending_freq_hz: f32,
    /// ⭐ **挂起音符已经收到过指向它的释放**：⭐ 淡出窗口内来的 `NoteOff` 落在
    pending_released: bool,
    /// ⭐ **音高形状下标**（`#311b`；[`NO_PITCH_SHAPE`] = 无弯音/滑音）。
    pitch_shape: u16,
    /// 本声部所属 MIDI / MPE 通道（`0..=15`）。
    channel: u8,
    /// 当前剩余滑音偏移（音分；向 `0.0` 指数收敛）。
    glide_cents: f32,
    /// FM 调制器当前相位（rad）。
    mod_phase: f32,
    /// FM 调制器相位增量（rad/sample）。
    mod_inc: f32,
    /// 本声部经力度与键位追踪修正后的基准截止频率（Hz）。
    base_cutoff_hz: f32,
}

impl PolyVoice {
    const IDLE: Self = Self {
        active: false,
        osc1: OscState::IDLE,
        osc2: OscState::IDLE,
        gain: 0.0,
        freq_hz: 0.0,
        start_sample: 0,
        end_sample: 0,
        env: Adsr::new(),
        filter_env: Adsr::new(),
        filter: LadderFilter::new(),
        fade_remaining: 0,
        pending: None,
        pending_freq_hz: f32::NAN,
        pending_released: false,
        pitch_shape: NO_PITCH_SHAPE,
        channel: 0,
        glide_cents: 0.0,
        mod_phase: 0.0,
        mod_inc: 0.0,
        base_cutoff_hz: TONE_BYPASS_CUTOFF_HZ,
    };

    /// 推进两条在用的振荡器支路与可选 FM 调制器的相位。
    #[inline]
    fn advance(&mut self, osc2_on: bool) {
        self.osc1.phase = self.osc1.phase.wrapping_add(self.osc1.inc);
        if osc2_on {
            self.osc2.phase = self.osc2.phase.wrapping_add(self.osc2.inc);
        }
        if self.mod_inc != 0.0 {
            self.mod_phase += self.mod_inc;
            if self.mod_phase >= core::f32::consts::TAU {
                self.mod_phase -= core::f32::consts::TAU;
            }
        }
    }

    /// ⭐ 在**音符局部**网格点上把两条支路弯到 `cents`（`#311b`）。
    #[inline]
    fn apply_pitch(&mut self, cents: f32, sample_rate: f32) {
        self.osc1.bend_to(cents, sample_rate);
        self.osc2.bend_to(cents, sample_rate);
    }
}

/// 窃取优先级：`0` = 正在释放（或已低于 −60 dBFS），`1` = 仍在持续发声。
#[must_use]
fn steal_priority(voice: &PolyVoice) -> u8 {
    let releasing = matches!(voice.env.stage(), AdsrStage::Release);
    if releasing || voice.env.value() < 0.001 {
        0
    } else {
        1
    }
}

/// 按 `u32` 定点相位在某一级波表上做 4 点 Hermite 三次插值（与 `Wavetable::sample` 同口径）。
#[inline]
#[must_use]
fn interpolate(samples: &[f32], phase: u32) -> f32 {
    let len = samples.len();
    if len == 0 {
        return 0.0;
    }
    let scaled = u64::from(phase) * len as u64;
    let i1 = (scaled >> 32) as usize;
    let i0 = if i1 == 0 { len - 1 } else { i1 - 1 };
    let i2 = if i1 + 1 == len { 0 } else { i1 + 1 };
    let i3 = if i2 + 1 == len { 0 } else { i2 + 1 };
    let t = (scaled & 0xFFFF_FFFF) as f32 * INV_PHASE_ONE_F32;
    crate::math::hermite4(samples[i0], samples[i1], samples[i2], samples[i3], t)
}

/// 本帧的振荡器和：`osc2` 关时**只算 `osc1`**（零开销；数值上的强度见模块文档 §2）。
#[inline]
#[must_use]
fn oscillator_sample(tables: &PolySynthTables, voice: &PolyVoice, osc2_on: bool) -> f32 {
    let first = interpolate(
        tables.samples(voice.osc1.table, voice.osc1.level),
        voice.osc1.phase,
    ) * voice.osc1.gain;
    if osc2_on {
        let second = interpolate(
            tables.samples(voice.osc2.table, voice.osc2.level),
            voice.osc2.phase,
        ) * voice.osc2.gain;
        // 双振荡器并联时按总电平归一化（总和 ≤ 1 保持原比例）：避免缺省双全幅叠加后
        // 单音就突破 ±1.0，同时在 osc2_level=0.5 时保持有效的混合比例。
        let total_gain = voice.osc1.gain + voice.osc2.gain;
        let normalise = if total_gain > 1.0 { total_gain } else { 1.0 };
        (first + second) / normalise
    } else {
        first
    }
}

/// 本帧振荡器输出：`fm_amount == 0.0` 时零开销委托 [`oscillator_sample`]；
/// `fm_amount > 0.0` 时以 `osc1` 为载波做 2-op 相位调制（仅用 `libm::sinf`）。
#[inline]
#[must_use]
fn voice_osc_sample(
    tables: &PolySynthTables,
    voice: &PolyVoice,
    osc2_on: bool,
    fm_amount: f32,
) -> f32 {
    if fm_amount <= 0.0 {
        return oscillator_sample(tables, voice, osc2_on);
    }
    let carrier_phase = voice.osc1.phase as f32 * (core::f32::consts::TAU * INV_PHASE_ONE_F32);
    let mod_sig = libm::sinf(voice.mod_phase);
    let first = libm::sinf(carrier_phase + fm_amount * mod_sig) * voice.osc1.gain;
    if osc2_on {
        let second = interpolate(
            tables.samples(voice.osc2.table, voice.osc2.level),
            voice.osc2.phase,
        ) * voice.osc2.gain;
        let total_gain = voice.osc1.gain + voice.osc2.gain;
        let normalise = if total_gain > 1.0 { total_gain } else { 1.0 };
        (first + second) / normalise
    } else {
        first
    }
}

/// 把一条振荡器设置解析成逐声部状态（触发时一次）。
#[must_use]
fn resolve_osc(
    settings: OscSettings,
    freq_hz: f32,
    base_inc: u32,
    sample_rate: f32,
    tables: &PolySynthTables,
) -> OscState {
    let table = settings.table.min(tables.len().saturating_sub(1));
    let (inc, level_freq) = if settings.detune_cents == 0.0 {
        (base_inc, freq_hz)
    } else {
        let ratio = exp2(settings.detune_cents / 1_200.0);
        let detuned = if ratio.is_finite() && ratio > 0.0 {
            freq_hz * ratio
        } else {
            freq_hz
        };
        (phase_increment(detuned, sample_rate), detuned)
    };
    OscState {
        phase: 0,
        inc,
        table,
        level: tables.level_for(table, level_freq, sample_rate),
        level_freq,
        gain: settings.level,
    }
}

/// 双振荡器减法复音合成器：**定容预分配声部池** + 确定性窃取 + 3 ms 指数淡出。
#[derive(Clone, Copy, Debug)]
pub struct PolySynth<const VOICES: usize = VOICES_PER_SLOT> {
    voices: [PolyVoice; VOICES],
    params: PolySynthParams,
    sample_rate: f32,
    /// 滤波器模板：系数在参数写入时算好（含 `tan`），触发时按值拷进声部
    filter_template: LadderFilter,
    /// 窃取淡出帧数（默认 3 ms ⇒ @48k = 144 帧）。判据可覆盖成 0（硬窃取）。
    steal_fade_frames: u32,
    voice_steals: u64,
    notes_triggered: u64,
    /// ⭐ **全局 LFO 的状态**（`T-FIX-277`）：每槽一份，所有声部共用
    lfo: Lfo,
    /// ⭐ **实时弯音轮的全局音分偏移**（本单新增）：所有实时声部在各自的音高
    live_bend_cents: f32,
    /// 每 MPE 通道弯音偏移（音分，定长零分配）。
    mpe_bend_cents: [f32; 16],
    /// 每 MPE 通道触后压力（`0.0..=1.0`）。
    mpe_pressure: [f32; 16],
    /// 每 MPE 通道滑音 / CC74 音色（`0.0..=1.0`）。
    mpe_slide: [f32; 16],
    /// 是否收到过非零 MPE 通道调制（为 false 时零开销走快路径）。
    mpe_active: bool,
    /// 上一个触发音符的基频（供 Portamento 滑音计算起点偏移）。
    last_note_freq_hz: Option<f32>,
    /// MIDI CC1 调制轮深度（`0.0..=1.0`，驱动 5.5 Hz ±50 cents 揉弦）。
    cc_mod_wheel: f32,
    /// MIDI CC1 揉弦相位（`0.0..1.0`）。
    cc_mod_phase: f32,
    /// 上一次渲染是否启用过 CC1 揉弦（归零时恢复声部音高）。
    cc_mod_was_active: bool,
    /// MIDI CC11 表情增益目标（`0.0..=1.0`，缺省 `1.0`）。
    cc_expression: f32,
    /// MIDI CC11 表情增益平滑状态（防阶跃咔嗒）。
    cc_expression_smooth: f32,
}

impl<const VOICES: usize> PolySynth<VOICES> {
    /// 构造：定长生部池 + 默认参数。**允许分配**（这一步在打开设备之前；
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let sample_rate = sanitise_sample_rate(sample_rate);
        let params = PolySynthParams::new();
        Self {
            voices: [PolyVoice::IDLE; VOICES],
            params,
            sample_rate,
            filter_template: configure_filter(&params, sample_rate),
            steal_fade_frames: steal_fade_frames_for(sample_rate),
            voice_steals: 0,
            notes_triggered: 0,
            lfo: Lfo::new(),
            live_bend_cents: 0.0,
            mpe_bend_cents: [0.0; 16],
            mpe_pressure: [0.0; 16],
            mpe_slide: [0.0; 16],
            mpe_active: false,
            last_note_freq_hz: None,
            cc_mod_wheel: 0.0,
            cc_mod_phase: 0.0,
            cc_mod_was_active: false,
            cc_expression: 1.0,
            cc_expression_smooth: 1.0,
        }
    }

    /// ⭐ **设实时弯音偏移**（音分；本单新增）。
    pub fn set_live_bend_cents(&mut self, cents: f32) {
        self.live_bend_cents = if cents.is_finite() { cents } else { 0.0 };
    }

    /// 应用 MIDI CC 控制（实时与离线共用，零分配）：
    /// - CC1: 调制轮揉弦（5.5 Hz，满度 ±50 cents）
    /// - CC11: 表情音量（`0.0..=1.0`，逐样本平滑）
    /// - CC71: 滤波器共振（`0.0..=0.92`）
    /// - CC74: 滤波器截止频率（80 Hz .. 18000 Hz 对数映射）
    pub fn set_midi_cc(&mut self, cc: u8, value: u8) {
        let norm = (f32::from(value.min(127)) / 127.0).clamp(0.0, 1.0);
        match cc {
            1 => {
                self.cc_mod_wheel = norm;
            }
            11 => {
                self.cc_expression = norm;
            }
            71 => {
                let res = norm * 0.92;
                self.set_filter_live(self.params.cutoff_hz, res, self.params.drive);
            }
            74 => {
                // 80 Hz .. 18000 Hz 对数映射
                let cutoff = 80.0 * libm::powf(225.0, norm);
                self.set_filter_live(cutoff, self.params.resonance, self.params.drive);
            }
            _ => {}
        }
    }

    /// 设置单个 MPE 通道（`0..=15`）的独立弯音（音分）、触后压力（`0..=1`）与滑音（`0..=1`）。
    /// 音频线程零分配；各声部按 `voice.channel` 独立消费，互不覆盖。
    pub fn set_mpe_channel(&mut self, channel: u8, bend_cents: f32, pressure: f32, slide: f32) {
        let ch = usize::from(channel & 0x0F);
        let bend = if bend_cents.is_finite() {
            bend_cents.clamp(-4800.0, 4800.0)
        } else {
            0.0
        };
        let press = if pressure.is_finite() {
            pressure.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let sl = if slide.is_finite() {
            slide.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.mpe_bend_cents[ch] = bend;
        self.mpe_pressure[ch] = press;
        self.mpe_slide[ch] = sl;
        self.mpe_active = self.mpe_bend_cents.iter().any(|&v| v != 0.0)
            || self.mpe_pressure.iter().any(|&v| v != 0.0)
            || self.mpe_slide.iter().any(|&v| v != 0.0);
    }

    /// 当前实时弯音偏移（音分）。
    #[must_use]
    pub const fn live_bend_cents(&self) -> f32 {
        self.live_bend_cents
    }

    /// 当前采样率 (Hz)。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 声部池容量（复音上限）。
    #[must_use]
    pub const fn voices(&self) -> usize {
        VOICES
    }

    /// 当前活跃声部数。
    #[must_use]
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|voice| voice.active).count()
    }

    /// 池满时的**软窃取**次数：每次窃取都给被终止声部套上 3 ms 淡出 [ARCH-RT-004]。
    #[must_use]
    pub const fn voice_steals(&self) -> u64 {
        self.voice_steals
    }

    /// 累计触发过的音符数。
    #[must_use]
    pub const fn notes_triggered(&self) -> u64 {
        self.notes_triggered
    }

    /// 当前窃取淡出帧数（默认 `3 ms × 采样率`）。
    #[must_use]
    pub const fn steal_fade_frames(&self) -> u32 {
        self.steal_fade_frames
    }

    /// 覆盖窃取淡出帧数（**判据/注入用**；0 = 硬窃取）。
    pub fn set_steal_fade_frames(&mut self, frames: u32) {
        self.steal_fade_frames = frames;
    }

    /// 当前参数。
    #[must_use]
    pub const fn params(&self) -> PolySynthParams {
        self.params
    }

    /// 校准采样率（快照边界）。采样率**真的变了**时，它重算**四类**采样率相关量，
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sample_rate = sanitise_sample_rate(sample_rate);
        if sample_rate == self.sample_rate {
            return;
        }
        self.sample_rate = sample_rate;
        self.steal_fade_frames = steal_fade_frames_for(sample_rate);
        self.filter_template = configure_filter(&self.params, sample_rate);
        self.retune_sounding_voices(sample_rate);
    }

    /// 把**在响声部**的全部采样率相关量重算到 `sample_rate`（只重算，不重置）。
    fn retune_sounding_voices(&mut self, sample_rate: f32) {
        let (cutoff, resonance, drive) = (
            self.params.cutoff_hz(),
            self.params.resonance(),
            self.params.drive(),
        );
        for voice in &mut self.voices {
            if !voice.active {
                continue;
            }
            voice.osc1.retune(sample_rate);
            voice.osc2.retune(sample_rate);
            if let Some(pending) = &mut voice.pending {
                pending.osc1.retune(sample_rate);
                pending.osc2.retune(sample_rate);
                pending.env.set_sample_rate(sample_rate);
                pending.filter_env.set_sample_rate(sample_rate);
            }
            voice.env.set_sample_rate(sample_rate);
            voice.filter_env.set_sample_rate(sample_rate);
            voice
                .filter
                .configure(sample_rate, cutoff, resonance, drive);
        }
    }

    /// 写入参数（快照边界/构造期）。`tables` 只用于把波表下标钳进库长度。
    pub fn set_params(&mut self, params: PolySynthParams, tables: &PolySynthTables) {
        let params = PolySynthParams {
            osc1: clamp_table(params.osc1, tables),
            osc2: clamp_table(params.osc2, tables),
            ..params
        };
        self.params = params;
        self.filter_template = configure_filter(&params, self.sample_rate);
    }

    /// 实时/逐块更新低通滤波器系数（零分配，保留在响声部的积分器状态以防爆音）。
    pub fn set_filter_live(&mut self, cutoff_hz: f32, resonance: f32, drive: f32) {
        let cutoff = if cutoff_hz.is_finite() {
            cutoff_hz.clamp(20.0, TONE_BYPASS_CUTOFF_HZ)
        } else {
            self.params.cutoff_hz
        };
        let res = if resonance.is_finite() {
            resonance.clamp(0.0, 1.0)
        } else {
            self.params.resonance
        };
        let drv = if drive.is_finite() {
            drive.clamp(0.0, 1.0)
        } else {
            self.params.drive
        };
        let bypass = cutoff >= 19_999.0 && res <= 0.0 && drv <= 0.0;
        self.params = self.params.with_filter(cutoff, res, drv, bypass);
        self.filter_template = configure_filter(&self.params, self.sample_rate);
        for voice in &mut self.voices {
            if voice.active {
                voice.filter.copy_coeffs_from(&self.filter_template);
            }
        }
    }

    /// 释放全部声部（走带 seek 的接入点）。不重算参数、不改采样率。
    pub fn reset(&mut self) {
        self.voices = [PolyVoice::IDLE; VOICES];
        self.lfo.reset();
        self.last_note_freq_hz = None;
        self.cc_mod_phase = 0.0;
        self.cc_mod_was_active = false;
        self.cc_expression_smooth = self.cc_expression;
    }

    /// 本器件引入的处理延迟：**恒为 `0` 帧** [ARCH-PDC-001]。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        0
    }

    /// ⭐ **这个请求频率上还有声部吗**（零分配、零锁；T-FIX-274）。
    #[must_use]
    pub fn holds(&self, freq_hz: f32) -> bool {
        self.voices.iter().any(|voice| {
            (voice.active && voice.freq_hz == freq_hz)
                || (voice.pending.is_some() && voice.pending_freq_hz == freq_hz)
        })
    }

    /// 回收"已过终点且包络已静音"的声部（快照边界的游标校正一并做）。
    pub fn note_off(&mut self, freq_hz: f32) -> u32 {
        let mut non_release_victim: Option<(u64, usize)> = None;
        let mut any_victim: Option<(u64, usize)> = None;
        let mut pending: Option<(u64, usize)> = None;
        for (index, voice) in self.voices.iter().enumerate() {
            if !voice.active {
                continue;
            }
            if voice.freq_hz == freq_hz {
                let key = (voice.start_sample, index);
                if voice.env.stage() != AdsrStage::Release
                    && non_release_victim.is_none_or(|current| key < current)
                {
                    non_release_victim = Some(key);
                }
                if any_victim.is_none_or(|current| key < current) {
                    any_victim = Some(key);
                }
            }
            if let Some(note) = voice.pending.as_ref()
                && voice.pending_freq_hz == freq_hz
            {
                let key = (note.start_sample, index);
                if pending.is_none_or(|current| key < current) {
                    pending = Some(key);
                }
            }
        }
        if let Some((_, index)) = non_release_victim.or(any_victim) {
            self.voices[index].env.gate_off();
            self.voices[index].filter_env.gate_off();
            return 1;
        }
        if let Some((_, index)) = pending {
            self.voices[index].pending_released = true;
            return 1;
        }
        0
    }

    /// ⭐ **只放"活声部"**（T-FIX-389）：候选集合与 [`Self::note_off`] 同一套挑选口径，
    pub fn note_off_live(&mut self, freq_hz: f32) -> u32 {
        let mut non_release_victim: Option<(u64, usize)> = None;
        let mut any_victim: Option<(u64, usize)> = None;
        let mut pending: Option<(u64, usize)> = None;
        for (index, voice) in self.voices.iter().enumerate() {
            if !voice.active {
                continue;
            }
            if voice.freq_hz == freq_hz && voice.end_sample == u64::MAX {
                let key = (voice.start_sample, index);
                if voice.env.stage() != AdsrStage::Release
                    && non_release_victim.is_none_or(|current| key < current)
                {
                    non_release_victim = Some(key);
                }
                if any_victim.is_none_or(|current| key < current) {
                    any_victim = Some(key);
                }
            }
            if let Some(note) = voice.pending.as_ref()
                && note.end_sample == u64::MAX
                && voice.pending_freq_hz == freq_hz
            {
                let key = (note.start_sample, index);
                if pending.is_none_or(|current| key < current) {
                    pending = Some(key);
                }
            }
        }
        if let Some((_, index)) = non_release_victim.or(any_victim) {
            self.voices[index].env.gate_off();
            self.voices[index].filter_env.gate_off();
            return 1;
        }
        if let Some((_, index)) = pending {
            self.voices[index].pending_released = true;
            return 1;
        }
        0
    }

    /// ⭐ **放掉某个频率上仍被按住的全部声部**（T-FIX-406：踏板抬起 / 离场排水用）。
    pub fn release_all(&mut self, freq_hz: f32) -> u32 {
        let mut released = 0u32;
        for voice in &mut self.voices {
            if !voice.active {
                continue;
            }
            if voice.freq_hz == freq_hz && voice.env.stage() != AdsrStage::Release {
                voice.env.gate_off();
                voice.filter_env.gate_off();
                released = released.saturating_add(1);
            }
            if !voice.pending_released
                && voice.pending.is_some()
                && voice.pending_freq_hz == freq_hz
            {
                voice.pending_released = true;
                released = released.saturating_add(1);
            }
        }
        released
    }

    /// 回收**已结束**的声部：包络已回到 `Idle` 且 `end_sample <= position` 的声部空槽化
    pub fn retire_finished(&mut self, position: u64) {
        for voice in &mut self.voices {
            if voice.active && voice.end_sample <= position && !voice.env.is_active() {
                *voice = PolyVoice::IDLE;
            }
        }
    }

    /// 触发一个音符：占用空槽；池满时按 [ARCH-RT-004] **软窃取**。
    pub fn note_on(&mut self, note: NoteEvent, tables: &PolySynthTables) {
        let base_inc = phase_increment(note.freq_hz, self.sample_rate);
        let osc1 = resolve_osc(
            self.params.osc1,
            note.freq_hz,
            base_inc,
            self.sample_rate,
            tables,
        );
        let osc2 = resolve_osc(
            self.params.osc2,
            note.freq_hz,
            base_inc,
            self.sample_rate,
            tables,
        );
        let glide_cents =
            if self.params.glide_s > 0.0 && note.freq_hz.is_finite() && note.freq_hz > 0.0 {
                self.last_note_freq_hz
                    .filter(|&prev| prev.is_finite() && prev > 0.0)
                    .map_or(0.0, |prev| {
                        (1_200.0 * libm::log2f(prev / note.freq_hz)).clamp(-4_800.0, 4_800.0)
                    })
            } else {
                0.0
            };
        if note.freq_hz.is_finite() && note.freq_hz > 0.0 {
            self.last_note_freq_hz = Some(note.freq_hz);
        }
        let mod_inc = if self.params.fm_amount > 0.0
            && note.freq_hz.is_finite()
            && note.freq_hz > 0.0
            && self.sample_rate > 0.0
        {
            (note.freq_hz * self.params.fm_ratio * core::f32::consts::TAU / self.sample_rate)
                .clamp(0.0, core::f32::consts::PI)
        } else {
            0.0
        };
        let base_cutoff_hz = if self.params.vel_to_cutoff == 0.0 && self.params.key_track == 0.0 {
            self.params.cutoff_hz
        } else {
            let vel_oct = self.params.vel_to_cutoff * note.gain.clamp(0.0, 1.0);
            let key_oct =
                if self.params.key_track > 0.0 && note.freq_hz.is_finite() && note.freq_hz > 0.0 {
                    self.params.key_track * libm::log2f((note.freq_hz / 261.6256).max(0.0625))
                } else {
                    0.0
                };
            (self.params.cutoff_hz * exp2(vel_oct + key_oct)).clamp(20.0, self.sample_rate * 0.45)
        };
        let pending = PendingNote {
            start_sample: note.start_sample,
            channel: note.channel,
            end_sample: note.end_sample,
            gain: note.gain,
            freq_hz: note.freq_hz,
            osc1,
            osc2,
            env: self.env_for(),
            filter_env: self.filter_env_for(),
            glide_cents,
            mod_inc,
            base_cutoff_hz,
        };

        if let Some(index) = self.voices.iter().position(|voice| !voice.active) {
            let voice = self.fresh_voice(&pending, note.pitch_shape);
            self.voices[index] = voice;
            self.notes_triggered = self.notes_triggered.saturating_add(1);
            return;
        }

        let mut best_key = (
            steal_priority(&self.voices[0]),
            self.voices[0].start_sample,
            0usize,
        );
        for (index, voice) in self.voices.iter().enumerate().skip(1) {
            let candidate = (steal_priority(voice), voice.start_sample, index);
            if candidate < best_key {
                best_key = candidate;
            }
        }
        let best = best_key.2;
        self.voice_steals = self.voice_steals.saturating_add(1);
        self.notes_triggered = self.notes_triggered.saturating_add(1);

        let fade_frames = self.steal_fade_frames;
        if fade_frames == 0 || !self.voices[best].active {
            let voice = self.fresh_voice(&pending, note.pitch_shape);
            self.voices[best] = voice;
            return;
        }
        let victim = &mut self.voices[best];
        if victim.fade_remaining == 0 {
            victim.env.start_steal_fade();
            victim.fade_remaining = fade_frames;
            victim.osc1.level = pending.osc1.level;
            victim.osc2.level = pending.osc2.level;
        }
        victim.end_sample = pending.end_sample;
        victim.pending = Some(pending);
        victim.pending_freq_hz = pending.freq_hz;
        victim.pending_released = false;
        victim.pitch_shape = note.pitch_shape;
    }

    /// 渲染本器件的下一个块（**实时路径**）。`out.len()` 就是本块的有效帧数。
    pub fn render(&mut self, tables: &PolySynthTables, position: u64, out: &mut [f32]) {
        self.render_with_pitch(tables, position, out, None);
    }

    /// ⭐ **带音高探针的渲染入口**（`#311b`）：语义、状态推进与实时纪律**逐字**沿用
    pub fn render_with_pitch(
        &mut self,
        tables: &PolySynthTables,
        position: u64,
        out: &mut [f32],
        pitch: Option<&dyn Fn(u16, u64) -> f32>,
    ) {
        out.fill(0.0);
        let block_end = position.saturating_add(out.len() as u64);
        let mut active_slots = [0usize; VOICES];
        let mut active_count = 0usize;
        for (idx, voice) in self.voices.iter().enumerate() {
            if voice.active && voice.start_sample < block_end {
                active_slots[active_count] = idx;
                active_count += 1;
            }
        }
        if active_count == 0 {
            return;
        }
        let filter_bypass = self.params.filter_bypass;
        let osc2_on = self.params.osc2.is_on();
        let sample_rate = self.sample_rate;
        let lfo_active = self.params.lfo_depth > 0.0;
        let lfo_wave = self.params.lfo_wave;
        let lfo_rate = self.params.lfo_rate_hz;
        let lfo_depth = self.params.lfo_depth;
        let lfo_target = self.params.lfo_target;
        let lfo_amp_active = lfo_active && lfo_target == LfoTarget::Amplitude;
        let lfo_cutoff_base = self.params.cutoff_hz;
        let lfo_resonance = self.params.resonance;
        let lfo_drive = self.params.drive;
        let fm_amount = self.params.fm_amount;
        let fm_active = fm_amount > 0.0;
        let has_filter_tracking = self.params.vel_to_cutoff > 0.0 || self.params.key_track > 0.0;
        let filter_env_active = self.params.filter_env_depth > 0.0 && !filter_bypass;
        let filter_env_depth = self
            .params
            .filter_env_depth
            .min(MAX_FILTER_ENV_DEPTH_OCTAVES);
        if self.mpe_active {
            for &idx in &active_slots[..active_count] {
                let voice = &mut self.voices[idx];
                let ch = usize::from(voice.channel & 0x0F);
                let bend = self.mpe_bend_cents[ch];
                if bend != 0.0 {
                    voice.apply_pitch(bend, sample_rate);
                }
                if !filter_bypass {
                    let slide = self.mpe_slide[ch];
                    if slide > 0.0 {
                        let base = if voice.base_cutoff_hz > 0.0 {
                            voice.base_cutoff_hz
                        } else {
                            lfo_cutoff_base
                        };
                        let mod_cutoff =
                            (base * libm::powf(2.0, slide * 2.0)).clamp(20.0, sample_rate * 0.45);
                        voice
                            .filter
                            .configure(sample_rate, mod_cutoff, lfo_resonance, lfo_drive);
                    }
                }
            }
        }
        if self.params.glide_s > 0.0 {
            let decay = libm::expf(-(out.len() as f32) / (self.params.glide_s * sample_rate));
            for &idx in &active_slots[..active_count] {
                let voice = &mut self.voices[idx];
                if voice.glide_cents != 0.0 {
                    voice.glide_cents *= decay;
                    if voice.glide_cents.abs() < 0.05 {
                        voice.glide_cents = 0.0;
                    }
                    let extra_bend = if self.mpe_active {
                        self.mpe_bend_cents[usize::from(voice.channel & 0x0F)]
                    } else {
                        0.0
                    };
                    voice.apply_pitch(voice.glide_cents + extra_bend, sample_rate);
                }
            }
        }
        if self.cc_mod_wheel > 1e-4 {
            const MOD_VIB_HZ: f32 = 5.5;
            const MOD_VIB_MAX_CENTS: f32 = 50.0;
            self.cc_mod_phase =
                (self.cc_mod_phase + MOD_VIB_HZ * (out.len() as f32) / sample_rate) % 1.0;
            let vib_cents = libm::sinf(self.cc_mod_phase * core::f32::consts::TAU)
                * self.cc_mod_wheel
                * MOD_VIB_MAX_CENTS;
            for &idx in &active_slots[..active_count] {
                let voice = &mut self.voices[idx];
                let mpe_bend = if self.mpe_active {
                    self.mpe_bend_cents[usize::from(voice.channel & 0x0F)]
                } else {
                    0.0
                };
                voice.apply_pitch(vib_cents + voice.glide_cents + mpe_bend, sample_rate);
            }
            self.cc_mod_was_active = true;
        } else if self.cc_mod_was_active {
            for &idx in &active_slots[..active_count] {
                let voice = &mut self.voices[idx];
                let mpe_bend = if self.mpe_active {
                    self.mpe_bend_cents[usize::from(voice.channel & 0x0F)]
                } else {
                    0.0
                };
                voice.apply_pitch(voice.glide_cents + mpe_bend, sample_rate);
            }
            self.cc_mod_was_active = false;
        }
        if !lfo_active {
            for &idx in &active_slots[..active_count] {
                let voice = &mut self.voices[idx];
                let first_frame = voice.start_sample.saturating_sub(position) as usize;
                let has_pitch = pitch.is_some() && voice.pitch_shape != NO_PITCH_SHAPE;
                if voice.fade_remaining == 0 && !filter_env_active && !has_pitch && !fm_active {
                    let t1 = tables.samples(voice.osc1.table, voice.osc1.level);
                    let g1 = voice.osc1.gain;
                    let inc1 = voice.osc1.inc;
                    let mut ph1 = voice.osc1.phase;
                    let mpe_press = if self.mpe_active {
                        1.0 + self.mpe_pressure[usize::from(voice.channel & 0x0F)] * 0.5
                    } else {
                        1.0
                    };
                    let vgain = voice.gain * mpe_press;
                    let end_sample = voice.end_sample;
                    let sustain_hold = voice.env.stage() == AdsrStage::Sustain
                        && position.saturating_add(out.len() as u64) <= end_sample;
                    let mut retired = false;
                    if osc2_on {
                        let t2 = tables.samples(voice.osc2.table, voice.osc2.level);
                        let normalise = (g1 + voice.osc2.gain).max(1.0);
                        let g1 = g1 / normalise;
                        let g2 = voice.osc2.gain / normalise;
                        let inc2 = voice.osc2.inc;
                        let mut ph2 = voice.osc2.phase;
                        if sustain_hold {
                            let envelope = voice.env.sustain();
                            if filter_bypass {
                                for output in out[first_frame..].iter_mut() {
                                    let osc = interpolate(t1, ph1) * g1 + interpolate(t2, ph2) * g2;
                                    *output += osc * envelope * vgain;
                                    ph1 = ph1.wrapping_add(inc1);
                                    ph2 = ph2.wrapping_add(inc2);
                                }
                            } else {
                                let mut scratch = [0.0f32; 128];
                                for chunk in out[first_frame..].chunks_mut(scratch.len()) {
                                    let n = chunk.len();
                                    for slot in scratch[..n].iter_mut() {
                                        let osc =
                                            interpolate(t1, ph1) * g1 + interpolate(t2, ph2) * g2;
                                        *slot = osc * envelope * vgain;
                                        ph1 = ph1.wrapping_add(inc1);
                                        ph2 = ph2.wrapping_add(inc2);
                                    }
                                    voice.filter.process_block_exact_add(&scratch[..n], chunk);
                                }
                            }
                        } else if filter_bypass {
                            for (offset, output) in out[first_frame..].iter_mut().enumerate() {
                                let now = position.saturating_add((first_frame + offset) as u64);
                                let envelope = voice.env.process(now < end_sample);
                                if !voice.env.is_active() {
                                    *voice = PolyVoice::IDLE;
                                    retired = true;
                                    break;
                                }
                                let osc = interpolate(t1, ph1) * g1 + interpolate(t2, ph2) * g2;
                                *output += osc * envelope * vgain;
                                ph1 = ph1.wrapping_add(inc1);
                                ph2 = ph2.wrapping_add(inc2);
                            }
                        } else {
                            let mut scratch = [0.0f32; 128];
                            let mut pos_frame = first_frame;
                            for chunk in out[first_frame..].chunks_mut(scratch.len()) {
                                let mut produced = 0usize;
                                for slot in scratch[..chunk.len()].iter_mut() {
                                    let now =
                                        position.saturating_add((pos_frame + produced) as u64);
                                    let envelope = voice.env.process(now < end_sample);
                                    if !voice.env.is_active() {
                                        retired = true;
                                        break;
                                    }
                                    let osc = interpolate(t1, ph1) * g1 + interpolate(t2, ph2) * g2;
                                    *slot = osc * envelope * vgain;
                                    ph1 = ph1.wrapping_add(inc1);
                                    ph2 = ph2.wrapping_add(inc2);
                                    produced += 1;
                                }
                                if produced > 0 {
                                    voice.filter.process_block_exact_add(
                                        &scratch[..produced],
                                        &mut chunk[..produced],
                                    );
                                }
                                if retired {
                                    *voice = PolyVoice::IDLE;
                                    break;
                                }
                                pos_frame += chunk.len();
                            }
                        }
                        if !retired {
                            voice.osc1.phase = ph1;
                            voice.osc2.phase = ph2;
                        }
                    } else {
                        if sustain_hold {
                            let envelope = voice.env.sustain();
                            if filter_bypass {
                                for output in out[first_frame..].iter_mut() {
                                    *output += interpolate(t1, ph1) * g1 * envelope * vgain;
                                    ph1 = ph1.wrapping_add(inc1);
                                }
                            } else {
                                let mut scratch = [0.0f32; 128];
                                for chunk in out[first_frame..].chunks_mut(scratch.len()) {
                                    let n = chunk.len();
                                    for slot in scratch[..n].iter_mut() {
                                        *slot = interpolate(t1, ph1) * g1 * envelope * vgain;
                                        ph1 = ph1.wrapping_add(inc1);
                                    }
                                    voice.filter.process_block_exact_add(&scratch[..n], chunk);
                                }
                            }
                        } else if filter_bypass {
                            for (offset, output) in out[first_frame..].iter_mut().enumerate() {
                                let now = position.saturating_add((first_frame + offset) as u64);
                                let envelope = voice.env.process(now < end_sample);
                                if !voice.env.is_active() {
                                    *voice = PolyVoice::IDLE;
                                    retired = true;
                                    break;
                                }
                                *output += interpolate(t1, ph1) * g1 * envelope * vgain;
                                ph1 = ph1.wrapping_add(inc1);
                            }
                        } else {
                            let mut scratch = [0.0f32; 128];
                            let mut pos_frame = first_frame;
                            for chunk in out[first_frame..].chunks_mut(scratch.len()) {
                                let mut produced = 0usize;
                                for slot in scratch[..chunk.len()].iter_mut() {
                                    let now =
                                        position.saturating_add((pos_frame + produced) as u64);
                                    let envelope = voice.env.process(now < end_sample);
                                    if !voice.env.is_active() {
                                        retired = true;
                                        break;
                                    }
                                    *slot = interpolate(t1, ph1) * g1 * envelope * vgain;
                                    ph1 = ph1.wrapping_add(inc1);
                                    produced += 1;
                                }
                                if produced > 0 {
                                    voice.filter.process_block_exact_add(
                                        &scratch[..produced],
                                        &mut chunk[..produced],
                                    );
                                }
                                if retired {
                                    *voice = PolyVoice::IDLE;
                                    break;
                                }
                                pos_frame += chunk.len();
                            }
                        }
                        if !retired {
                            voice.osc1.phase = ph1;
                        }
                    }
                    continue;
                }
                let mut last_filter_env_bits = u32::MAX;
                for (offset, output) in out[first_frame..].iter_mut().enumerate() {
                    let now = position.saturating_add((first_frame + offset) as u64);
                    if now < voice.start_sample {
                        continue;
                    }
                    if voice.fade_remaining > 0 {
                        voice.fade_remaining -= 1;
                        let envelope = voice.env.process(false);
                        if voice.fade_remaining == 0 && voice.pending.is_some() {
                            if let Some(pending) = voice.pending.take() {
                                voice.osc1 = OscState {
                                    phase: 0,
                                    ..pending.osc1
                                };
                                voice.osc2 = OscState {
                                    phase: 0,
                                    ..pending.osc2
                                };
                                voice.gain = pending.gain;
                                voice.start_sample = pending.start_sample.max(now);
                                voice.end_sample = pending.end_sample;
                                voice.env = pending.env;
                                voice.filter_env = pending.filter_env;
                                voice.freq_hz = pending.freq_hz;
                                voice.mod_phase = 0.0;
                                voice.mod_inc = pending.mod_inc;
                                voice.base_cutoff_hz = pending.base_cutoff_hz;
                                if !filter_bypass && pending.base_cutoff_hz != self.params.cutoff_hz
                                {
                                    voice.filter.configure(
                                        sample_rate,
                                        pending.base_cutoff_hz,
                                        lfo_resonance,
                                        lfo_drive,
                                    );
                                }
                                if voice.pending_released {
                                    voice.env.gate_off();
                                    voice.filter_env.gate_off();
                                }
                                voice.pending_released = false;
                            }
                        } else {
                            let mut sample = voice_osc_sample(tables, voice, osc2_on, fm_amount)
                                * envelope
                                * voice.gain;
                            if !filter_bypass {
                                sample = voice.filter.process(sample);
                            }
                            *output += sample;
                            voice.advance(osc2_on);
                            if !voice.env.is_active() {
                                *voice = PolyVoice::IDLE;
                                break;
                            }
                            continue;
                        }
                    }
                    let gate = now < voice.end_sample;
                    if filter_env_active {
                        let filter_env_value = voice.filter_env.process(gate);
                        if now.is_multiple_of(LFO_UPDATE_SAMPLES) {
                            let fe_bits = filter_env_value.to_bits();
                            if fe_bits != last_filter_env_bits {
                                last_filter_env_bits = fe_bits;
                                let cutoff = voice.base_cutoff_hz
                                    * exp2(filter_env_depth * filter_env_value);
                                voice.filter.configure(
                                    sample_rate,
                                    cutoff,
                                    lfo_resonance,
                                    lfo_drive,
                                );
                            }
                        }
                    }
                    if let Some(probe) = pitch
                        && voice.pitch_shape != NO_PITCH_SHAPE
                    {
                        let local = now - voice.start_sample;
                        if local.is_multiple_of(PITCH_UPDATE_SAMPLES) {
                            let cents = probe(voice.pitch_shape, local);
                            voice.apply_pitch(cents, sample_rate);
                        }
                    }
                    let envelope = voice.env.process(gate);
                    if !voice.env.is_active() {
                        *voice = PolyVoice::IDLE;
                        break;
                    }
                    let mut sample =
                        voice_osc_sample(tables, voice, osc2_on, fm_amount) * envelope * voice.gain;
                    if !filter_bypass {
                        sample = voice.filter.process(sample);
                    }
                    *output += sample;
                    voice.advance(osc2_on);
                }
            }
            if (self.cc_expression - 1.0).abs() > 1e-5
                || (self.cc_expression_smooth - 1.0).abs() > 1e-5
            {
                let alpha = 1.0 - libm::expf(-1.0 / (0.005 * sample_rate).max(1.0));
                let target = self.cc_expression;
                let mut smooth = self.cc_expression_smooth;
                for sample in out.iter_mut() {
                    smooth += (target - smooth) * alpha;
                    *sample *= smooth;
                }
                self.cc_expression_smooth = smooth;
            }
            return;
        }
        for (frame, output) in out.iter_mut().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let now = position.saturating_add(frame as u64);
            let mut accumulator = 0.0f32;
            let mut lfo_value = self.lfo.value;
            let mut lfo_amp = 1.0f32;
            if lfo_active {
                let frame_sounds = active_slots[..active_count].iter().any(|&slot| {
                    let voice = &self.voices[slot];
                    voice.active && now >= voice.start_sample
                });
                if frame_sounds {
                    lfo_value = self.lfo.process(lfo_wave, lfo_rate, sample_rate);
                    if lfo_amp_active {
                        lfo_amp = 1.0 - lfo_depth.min(1.0) * (1.0 - lfo_value) * 0.5;
                    }
                }
            }
            let lfo_update_tick = now.is_multiple_of(LFO_UPDATE_SAMPLES);
            // 当仅 LFO 调制截止频率且未启用滤波器包络时，本帧全部声部共享同一截止频率：
            // 仅算一次 `exp2` + `tanf`，各声部 `copy_coeffs_from` 零开销复用（逐位一致）。
            let shared_lfo_filter = if lfo_update_tick
                && lfo_active
                && lfo_target == LfoTarget::Cutoff
                && !filter_env_active
                && !has_filter_tracking
            {
                let cutoff = lfo_cutoff_base * exp2(lfo_depth.min(4.0) * lfo_value);
                let mut template = self.filter_template;
                template.configure(sample_rate, cutoff, lfo_resonance, lfo_drive);
                Some(template)
            } else {
                None
            };
            for &slot in &active_slots[..active_count] {
                let voice = &mut self.voices[slot];
                if !voice.active || now < voice.start_sample {
                    continue;
                }
                if voice.fade_remaining > 0 {
                    voice.fade_remaining -= 1;
                    let envelope = voice.env.process(false);
                    if voice.fade_remaining == 0 && voice.pending.is_some() {
                        if let Some(pending) = voice.pending.take() {
                            voice.osc1 = OscState {
                                phase: 0,
                                ..pending.osc1
                            };
                            voice.osc2 = OscState {
                                phase: 0,
                                ..pending.osc2
                            };
                            voice.gain = pending.gain;
                            voice.start_sample = pending.start_sample.max(now);
                            voice.end_sample = pending.end_sample;
                            voice.env = pending.env;
                            voice.filter_env = pending.filter_env;
                            voice.freq_hz = pending.freq_hz;
                            voice.mod_phase = 0.0;
                            voice.mod_inc = pending.mod_inc;
                            voice.base_cutoff_hz = pending.base_cutoff_hz;
                            if !filter_bypass && pending.base_cutoff_hz != self.params.cutoff_hz {
                                voice.filter.configure(
                                    sample_rate,
                                    pending.base_cutoff_hz,
                                    lfo_resonance,
                                    lfo_drive,
                                );
                            }
                            if voice.pending_released {
                                voice.env.gate_off();
                                voice.filter_env.gate_off();
                            }
                            voice.pending_released = false;
                        }
                    } else {
                        let mut sample = voice_osc_sample(tables, voice, osc2_on, fm_amount)
                            * envelope
                            * voice.gain;
                        if lfo_amp_active {
                            sample *= lfo_amp;
                        }
                        if !filter_bypass {
                            sample = voice.filter.process(sample);
                        }
                        accumulator += sample;
                        voice.advance(osc2_on);
                        if !voice.env.is_active() {
                            *voice = PolyVoice::IDLE;
                        }
                        continue;
                    }
                }
                let gate = now < voice.end_sample;
                let filter_env_value = if filter_env_active {
                    voice.filter_env.process(gate)
                } else {
                    0.0
                };
                if (lfo_active || filter_env_active) && lfo_update_tick {
                    if let Some(ref shared) = shared_lfo_filter {
                        voice.filter.copy_coeffs_from(shared);
                    } else {
                        let mut cutoff_octaves = 0.0f32;
                        let mut cutoff_touched = false;
                        if lfo_active && lfo_target == LfoTarget::Cutoff {
                            cutoff_octaves += lfo_depth.min(4.0) * lfo_value;
                            cutoff_touched = true;
                        }
                        if filter_env_active {
                            cutoff_octaves += filter_env_depth * filter_env_value;
                            cutoff_touched = true;
                        }
                        if cutoff_touched {
                            let cutoff = voice.base_cutoff_hz * exp2(cutoff_octaves);
                            voice
                                .filter
                                .configure(sample_rate, cutoff, lfo_resonance, lfo_drive);
                        }
                    }
                    if lfo_active {
                        match lfo_target {
                            LfoTarget::Pitch => {
                                if voice.pitch_shape == NO_PITCH_SHAPE {
                                    voice.apply_pitch(lfo_depth * lfo_value, sample_rate);
                                }
                            }
                            LfoTarget::Cutoff | LfoTarget::Amplitude => {}
                        }
                    }
                }
                if let Some(probe) = pitch
                    && voice.pitch_shape != NO_PITCH_SHAPE
                {
                    let local = now - voice.start_sample;
                    if local.is_multiple_of(PITCH_UPDATE_SAMPLES) {
                        let mut cents = probe(voice.pitch_shape, local);
                        if lfo_active && lfo_target == LfoTarget::Pitch {
                            cents += lfo_depth * lfo_value;
                        }
                        voice.apply_pitch(cents, sample_rate);
                    }
                }
                let envelope = voice.env.process(gate);
                if !voice.env.is_active() {
                    *voice = PolyVoice::IDLE;
                    continue;
                }
                let mut sample =
                    voice_osc_sample(tables, voice, osc2_on, fm_amount) * envelope * voice.gain;
                if lfo_amp_active {
                    sample *= lfo_amp;
                }
                if !filter_bypass {
                    sample = voice.filter.process(sample);
                }
                accumulator += sample;
                voice.advance(osc2_on);
            }
            *output = accumulator;
        }
        if (self.cc_expression - 1.0).abs() > 1e-5 || (self.cc_expression_smooth - 1.0).abs() > 1e-5
        {
            let alpha = 1.0 - libm::expf(-1.0 / (0.005 * sample_rate).max(1.0));
            let target = self.cc_expression;
            let mut smooth = self.cc_expression_smooth;
            for sample in out.iter_mut() {
                smooth += (target - smooth) * alpha;
                *sample *= smooth;
            }
            self.cc_expression_smooth = smooth;
        }
    }

    /// 单个声部的诊断快照：`(活跃, end_sample, 包络阶段, 淡出剩余)`。
    #[must_use]
    pub fn debug_voice(&self, index: usize) -> Option<(bool, u64, AdsrStage, u32)> {
        self.voices.get(index).map(|voice| {
            (
                voice.active,
                voice.end_sample,
                voice.env.stage(),
                voice.fade_remaining,
            )
        })
    }

    /// ⭐ **只读取值器**（⛔ 不改行为、⛔ 不加字段）：当前活跃声部里
    #[must_use]
    pub fn debug_gain_for_freq(&self, freq_hz: f32) -> Option<f32> {
        self.voices
            .iter()
            .find(|voice| voice.active && voice.freq_hz == freq_hz)
            .map(|voice| voice.gain)
    }

    /// ⭐ **只读取值器**（⛔ 不改行为、⛔ 不加字段）：LFO 目标为截止频率时的
    #[must_use]
    pub fn debug_lfo_cutoff_hz(&self) -> f32 {
        let base = self.params.cutoff_hz;
        if self.params.lfo_depth <= 0.0 || self.params.lfo_target != LfoTarget::Cutoff {
            return base;
        }
        let octaves = self.params.lfo_depth.min(4.0) * self.lfo.value;
        let effective = base * exp2(octaves);
        if effective.is_finite() {
            effective.clamp(20.0, self.sample_rate * 0.45)
        } else {
            base
        }
    }

    /// 新建一个"刚起音"的声部（空槽路径与硬窃取路径用）。
    #[must_use]
    fn fresh_voice(&self, pending: &PendingNote, pitch_shape: u16) -> PolyVoice {
        let mut voice = PolyVoice {
            active: true,
            osc1: pending.osc1,
            osc2: pending.osc2,
            gain: pending.gain,
            freq_hz: pending.freq_hz,
            start_sample: pending.start_sample,
            end_sample: pending.end_sample,
            env: pending.env,
            filter_env: pending.filter_env,
            filter: self.filter_template,
            fade_remaining: 0,
            pending: None,
            pending_freq_hz: f32::NAN,
            pending_released: false,
            pitch_shape,
            channel: pending.channel,
            glide_cents: pending.glide_cents,
            mod_phase: 0.0,
            mod_inc: pending.mod_inc,
            base_cutoff_hz: pending.base_cutoff_hz,
        };
        if !self.params.filter_bypass && voice.base_cutoff_hz != self.params.cutoff_hz {
            voice.filter.configure(
                self.sample_rate,
                voice.base_cutoff_hz,
                self.params.resonance,
                self.params.drive,
            );
        }
        if voice.glide_cents != 0.0 {
            voice.apply_pitch(voice.glide_cents, self.sample_rate);
        }
        voice
    }

    /// 按当前参数造一个"已 gate_on、电平 0"的包络。
    #[must_use]
    fn env_for(&self) -> Adsr {
        let mut env = Adsr::new();
        env.set_sample_rate(self.sample_rate);
        env.set_params(
            self.params.attack_s,
            self.params.decay_s,
            self.params.sustain,
            self.params.release_s,
        );
        env.reset();
        env.gate_on();
        env
    }

    /// 按当前参数造一个"已 `gate_on`、电平 0"的**滤波器包络**（`T-FIX-276`）。
    #[must_use]
    fn filter_env_for(&self) -> Adsr {
        let mut env = Adsr::new();
        env.set_sample_rate(self.sample_rate);
        env.set_params(
            self.params.filter_env_attack_s,
            self.params.filter_env_decay_s,
            self.params.filter_env_sustain,
            self.params.filter_env_release_s,
        );
        env.reset();
        env.gate_on();
        env
    }
}

impl<const VOICES: usize> Default for PolySynth<VOICES> {
    fn default() -> Self {
        Self::new(crate::DEFAULT_SAMPLE_RATE_HZ)
    }
}

/// 按参数在给定采样率下武装一个滤波器（含 `tan`，超越函数类）。
#[must_use]
fn configure_filter(params: &PolySynthParams, sample_rate: f32) -> LadderFilter {
    let mut filter = LadderFilter::new();
    filter.configure(
        sample_rate,
        params.cutoff_hz,
        params.resonance,
        params.drive,
    );
    filter
}

/// 把波表下标钳进库长度（`set_params` 时一次，之后触发不再需要库）。
#[must_use]
fn clamp_table(settings: OscSettings, tables: &PolySynthTables) -> OscSettings {
    OscSettings {
        table: settings.table.min(tables.len().saturating_sub(1)),
        ..settings
    }
}

/// 采样率下限钳制（与 `crate::MIN_SAMPLE_RATE` 同口径）。
#[must_use]
fn sanitise_sample_rate(sample_rate: u32) -> f32 {
    let value = sample_rate as f32;
    if value.is_finite() && value >= MIN_SAMPLE_RATE {
        value
    } else {
        MIN_SAMPLE_RATE
    }
}

#[cfg(test)]
mod hermite_polysynth_tests {
    use super::interpolate;

    #[test]
    fn hermite4_polysynth_interpolate_preserves_high_harmonic_accuracy_at_half_sample() {
        let len = 64usize;
        let harmonic = 10.0_f32;
        let table: Vec<f32> = (0..len)
            .map(|i| libm::sinf(core::f32::consts::TAU * harmonic * (i as f32) / (len as f32)))
            .collect();
        let mut max_hermite_err = 0.0_f32;
        let mut max_linear_err = 0.0_f32;
        for i in 0..len {
            let phase_f = (i as f64 + 0.5) / (len as f64);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let phase_u32 = (phase_f * 4_294_967_296.0).round() as u32;
            let exact = libm::sinf(core::f32::consts::TAU * harmonic * phase_f as f32);
            let h = interpolate(&table, phase_u32);
            let lin = 0.5 * (table[i] + table[(i + 1) % len]);
            max_hermite_err = max_hermite_err.max((h - exact).abs());
            max_linear_err = max_linear_err.max((lin - exact).abs());
        }
        assert!(
            max_hermite_err < max_linear_err * 0.25,
            "Hermite4 PolySynth 插值误差 ({max_hermite_err:.6}) 应远低于线性插值 ({max_linear_err:.6})"
        );
    }

    #[test]
    fn portamento_glide_smoothly_slides_pitch_toward_target_note() {
        use super::*;
        let tables = PolySynthTables::from_recipes(&[crate::oscillator::HOLLOW]);
        let sr = 48_000u32;
        let params = PolySynthParams::new()
            .with_oscillators(OscSettings::new(0, 1.0, 0.0), OscSettings::off())
            .with_envelope(0.001, 0.01, 1.0, 0.05)
            .with_glide(0.08);
        let mut synth = PolySynth::<8>::new(sr);
        synth.set_params(params, &tables);

        synth.note_on(NoteEvent::new(0, 9600, 220.0, 0.5), &tables);
        let mut buf = [0.0f32; 256];
        synth.render(&tables, 0, &mut buf);

        synth.note_on(NoteEvent::new(256, 60_000, 440.0, 0.5), &tables);
        let target_inc = phase_increment(440.0, sr as f32);
        let start_inc = phase_increment(220.0, sr as f32);
        let v_idx = synth
            .voices
            .iter()
            .position(|v| v.active && (v.freq_hz - 440.0).abs() < 1e-3)
            .expect("second voice must be active");
        let inc_initial = synth.voices[v_idx].osc1.inc;
        assert!(
            inc_initial < target_inc && inc_initial >= start_inc.saturating_sub(2),
            "initial glided increment {inc_initial} should start near 220 Hz ({start_inc}) below 440 Hz ({target_inc})"
        );

        for b in 0..8 {
            synth.render(&tables, 256 + b * 256, &mut buf);
        }
        let inc_mid = synth.voices[v_idx].osc1.inc;
        assert!(
            inc_mid > inc_initial && inc_mid < target_inc,
            "mid-glide increment {inc_mid} should lie strictly between {inc_initial} and {target_inc}"
        );

        for b in 8..160 {
            synth.render(&tables, 256 + b * 256, &mut buf);
        }
        let inc_end = synth.voices[v_idx].osc1.inc;
        assert_eq!(
            inc_end, target_inc,
            "glide should converge cleanly to target frequency increment"
        );
    }

    #[test]
    fn lfo_pitch_depth_is_in_cents() {
        use super::*;
        let tables = PolySynthTables::from_recipes(&[crate::oscillator::HOLLOW]);
        let sr = 48_000u32;
        let params = PolySynthParams::new()
            .with_oscillators(OscSettings::new(0, 1.0, 0.0), OscSettings::off())
            .with_envelope(0.001, 0.01, 1.0, 0.05)
            .with_lfo(LfoWave::Sine, 5.0, 5.0, LfoTarget::Pitch);
        let mut synth = PolySynth::<8>::new(sr);
        synth.set_params(params, &tables);
        synth.note_on(NoteEvent::new(0, 60_000, 440.0, 0.5), &tables);
        let mut buf = [0.0_f32; 256];
        let base_inc = synth.voices[0].osc1.inc;
        let mut max_delta = 0u64;
        for b in 0..40 {
            synth.render(&tables, b * 256, &mut buf);
            let cur = synth.voices[0].osc1.inc;
            max_delta = max_delta.max(u64::from(cur.abs_diff(base_inc)));
        }
        // 5 cents -> ~0.29% freq shift -> > 50_000 phase inc delta at 440Hz/48kHz
        assert!(
            max_delta > 50_000,
            "lfo_depth=5 on Pitch must produce audible ~5 cent vibrato, got inc delta {max_delta}"
        );
    }
    #[test]
    fn lfo_amplitude_depth_is_attenuation_only_and_never_boosts() {
        use super::*;
        let tables = PolySynthTables::from_recipes(&[crate::oscillator::HOLLOW]);
        let sr = 48_000u32;
        let mk_params = |depth: f32| {
            PolySynthParams::new()
                .with_oscillators(OscSettings::new(0, 1.0, 0.0), OscSettings::off())
                .with_envelope(0.001, 0.01, 1.0, 0.05)
                .with_lfo(LfoWave::Sine, 5.0, depth, LfoTarget::Amplitude)
        };
        let mut dry = PolySynth::<8>::new(sr);
        dry.set_params(mk_params(0.0), &tables);
        dry.note_on(NoteEvent::new(0, 60_000, 440.0, 0.5), &tables);
        let mut wet = PolySynth::<8>::new(sr);
        wet.set_params(mk_params(1.0), &tables);
        wet.note_on(NoteEvent::new(0, 60_000, 440.0, 0.5), &tables);
        let mut dbuf = [0.0_f32; 256];
        let mut wbuf = [0.0_f32; 256];
        let mut dry_peak = 0.0f32;
        let mut wet_peak = 0.0f32;
        let mut wet_min_window = f32::MAX;
        for b in 0..80 {
            dry.render(&tables, b * 256, &mut dbuf);
            wet.render(&tables, b * 256, &mut wbuf);
            for (d, w) in dbuf.iter().zip(wbuf.iter()) {
                dry_peak = dry_peak.max(d.abs());
                wet_peak = wet_peak.max(w.abs());
                wet_min_window = wet_min_window.min(w.abs());
            }
        }
        assert!(
            wet_peak <= dry_peak + 1e-5,
            "amplitude LFO boosted peak: dry={dry_peak} wet={wet_peak}"
        );
        assert!(
            wet_peak < dry_peak,
            "depth=1 should attenuate at least part of the cycle"
        );
        let _ = wet_min_window;
    }
    #[test]
    fn dual_oscillator_sum_is_normalised_to_unity_headroom() {
        use super::*;
        let tables = PolySynthTables::from_recipes(&[crate::oscillator::HOLLOW]);
        let sr = 48_000u32;
        let render_peak = |second: OscSettings| {
            let params = PolySynthParams::new()
                .with_oscillators(OscSettings::new(0, 1.0, 0.0), second)
                .with_envelope(0.001, 0.01, 1.0, 0.05);
            let mut synth = PolySynth::<8>::new(sr);
            synth.set_params(params, &tables);
            synth.note_on(NoteEvent::new(0, 60_000, 440.0, 0.5), &tables);
            let mut buf = [0.0_f32; 256];
            let mut peak = 0.0f32;
            for b in 0..20 {
                synth.render(&tables, b * 256, &mut buf);
                for v in buf {
                    peak = peak.max(v.abs());
                }
            }
            peak
        };
        let single = render_peak(OscSettings::off());
        let dual = render_peak(OscSettings::new(1, 0.5, 0.0));
        assert!(
            dual <= single * 1.02 + 1e-4,
            "dual peak {dual} exceeded single {single}"
        );
    }
}

#[cfg(test)]
mod genre_preset_render_tests {
    use super::*;

    #[test]
    fn all_nine_genre_presets_resolve_and_render_finite_audio() {
        let names = [
            "acid_303",
            "reese_bass",
            "supersaw_lead",
            "lofi_rhodes",
            "phonk_bell",
            "g_funk_lead",
            "ambient_pad",
            "shoegaze_wall",
            "synthwave_bass",
        ];
        let recipes = crate::oscillator::FACTORY_RECIPES.map(|(_, r)| r);
        let tables = PolySynthTables::from_recipes(&recipes);
        for name in names {
            let p = PolySynthParams::from_genre_preset(name).expect("preset must resolve");
            let mut synth: PolySynth<4> = PolySynth::new(48_000);
            synth.set_params(p, &tables);
            synth.note_on(NoteEvent::new(0, 48_000, 261.63, 0.8), &tables);
            let mut out = vec![0.0f32; 4096];
            synth.render(&tables, 0, &mut out);
            let peak = out.iter().fold(0.0f32, |m, &x| {
                assert!(x.is_finite(), "non-finite sample in preset {name}");
                m.max(x.abs())
            });
            assert!(peak > 1e-5, "preset {name} produced silence");
        }
    }

    #[test]
    fn negative_lfo_rate_and_depth_clamp_to_zero() {
        let p = PolySynthParams::default().with_lfo(LfoWave::Sine, -3.5, -12.0, LfoTarget::Pitch);
        assert_eq!(p.lfo_rate_hz, 0.0);
        assert_eq!(p.lfo_depth, 0.0);
    }
}
