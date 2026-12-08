//! 表现力 MIDI 音符与音乐性基础类型 [MODEL-AST-005]。

use serde::{Deserialize, Serialize};

use crate::error::ModelError;
use crate::ids::EntityId;

/// MIDI 音高的合法上界（含），标准 128 半音。
pub const MIDI_PITCH_MAX: u8 = 127;

/// MIDI 力度的合法上界（含）。
pub const MIDI_VELOCITY_MAX: u8 = 127;

/// MIDI 通道的合法上界（含，0..=15）。
pub const MIDI_CHANNEL_MAX: u8 = 15;

/// `ratchet` 连击数的合法下界（含）。
pub const RATCHET_MIN: u8 = 1;

/// `ratchet` 连击数的合法上界（含）。
pub const RATCHET_MAX: u8 = 16;

/// 微时值偏移的合法绝对值上界（含）：±240 tick = ±1/16 音符 @960 PPQ。
pub const MICRO_TIMING_MAX_ABS: i16 = 240;

/// 手动相位对齐窗口的合法绝对值上界（含，单位：采样）：±4800 采样。
pub const PHASE_ALIGN_MAX_ABS_SAMPLES: i32 = 4800;

/// 轨级调律偏移的合法绝对值上界（含，单位：音分）：±100 音分。
pub const TRACK_TUNE_MAX_ABS_CENTS: f64 = 100.0;

/// 音频片段**弹性拉伸比**的合法下界（含，单位：输出秒 / 输入秒）。
pub const AUDIO_CLIP_STRETCH_MIN: f32 = 0.25;

/// 音频片段**弹性拉伸比**的合法上界（含）。
pub const AUDIO_CLIP_STRETCH_MAX: f32 = 4.0;

/// 音频片段**音高移动**的合法绝对值上界（含，单位：音分）：±1200 音分。
pub const AUDIO_CLIP_PITCH_MAX_ABS_CENTS: f32 = 1200.0;

/// `probability` 的合法下界（含）。
pub const PROBABILITY_MIN: f32 = 0.0;

/// `probability` 的合法上界（含）：与 [`PROBABILITY_MIN`] 同源，见那里的说明。
pub const PROBABILITY_MAX: f32 = 1.0;

/// 弯音曲线单个点的 `cents` 合法绝对值上界（含）：±1200 = ±1 个八度。
pub const PITCH_BEND_CENTS_MAX_ABS: i16 = 1200;

/// 弯音音分下界（`-1200`，对应 `-PITCH_BEND_CENTS_MAX_ABS`）[MODEL-AST-005, ADR-0012 D2]。
pub const MIN_PITCH_BEND_CENTS: i16 = -PITCH_BEND_CENTS_MAX_ABS;

/// 弯音音分上界（`1200`，对应 `PITCH_BEND_CENTS_MAX_ABS`）[MODEL-AST-005, ADR-0012 D2]。
pub const MAX_PITCH_BEND_CENTS: i16 = PITCH_BEND_CENTS_MAX_ABS;

/// 默认力度。
pub const DEFAULT_VELOCITY: u8 = 100;

/// 默认音符时值（一个四分音符 = 960 tick）[MODEL-AST-001]。
pub const DEFAULT_DURATION_TICKS: u64 = crate::ids::PPQ;

/// 曲线形状 [MODEL-AST-005]。
#[derive(
    Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
pub enum CurveType {
    /// 线性插值。
    #[default]
    Linear,
    /// 指数插值。
    Exponential,
    /// 对数插值。
    Logarithmic,
    /// S 型（缓入缓出）插值。
    SCurve,
}

impl CurveType {
    /// 把归一化位置 `t ∈ [0,1]` 映射为归一化插值权重 `u ∈ [0,1]`。
    #[must_use]
    pub fn ease(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::Exponential => t * t,
            Self::Logarithmic => t * (2.0 - t),
            Self::SCurve => t * t * (3.0 - 2.0 * t),
        }
    }
}

/// 滑音配置 [MODEL-AST-005]。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlideConfig {
    /// 滑音的时值 (tick)，必须非零。
    pub duration_ticks: u64,
    /// 滑音结束时的目标音高 (0..=127)。
    pub target_pitch: u8,
    /// 滑音曲线形状。
    pub curve: CurveType,
}

impl SlideConfig {
    /// 校验滑音配置的取值范围 [MODEL-AST-005]。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.target_pitch > MIDI_PITCH_MAX {
            return Err(ModelError::PitchOutOfRange {
                value: u16::from(self.target_pitch),
            });
        }
        if self.duration_ticks == 0 {
            return Err(ModelError::ZeroDuration);
        }
        Ok(())
    }
}

impl Default for SlideConfig {
    /// 默认滑音：一个八分音符的线性滑向当前音高（由调用方随后覆盖 `target_pitch`）。
    fn default() -> Self {
        Self {
            duration_ticks: crate::ids::PPQ / 2,
            target_pitch: 0,
            curve: CurveType::Linear,
        }
    }
}

/// 表现力 MIDI 音符 [MODEL-AST-005]。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MidiNote {
    /// 音符身份 [MODEL-AST-001]。
    pub id: EntityId,
    /// 起始 tick (960 PPQ 整数时钟，绝不用浮点)。
    pub start_tick: u64,
    /// 时值 (tick)，必须非零。
    pub duration_ticks: u64,
    /// 音高 0..=127。
    pub pitch: u8,
    /// 力度 0..=127。
    pub velocity: u8,
    /// MIDI 通道 0..=15；`None` 表示遵循所属轨道默认通道。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    /// 触发概率：`None` = 必然触发；`Some(0.0)` = 永不触发；必须在 0.0..=1.0 且有限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probability: Option<f32>,
    /// 连击次数 1..=16；`None` 等价于 1。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratchet: Option<u8>,
    /// 微时值偏移 -240..=240 tick；`None` 等价于 0。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub micro_timing_ticks: Option<i16>,
    /// 滑音配置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slide: Option<SlideConfig>,
    /// 弯音曲线 `(tick, cents)` 序列，按 tick 升序；空表示无弯音。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_bend_curve: Vec<(u64, i16)>,
    /// 歌词音节。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syllable: Option<String>,
    /// 音素序列（歌声合成的对齐输入）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phonemes: Vec<String>,
}

impl MidiNote {
    /// 构造一个确定性的、**合法**的音符（便于测试与默认夹具）。
    #[must_use]
    pub fn new(id: EntityId, start_tick: u64, pitch: u8, duration_ticks: u64) -> Self {
        Self {
            id,
            start_tick,
            duration_ticks,
            pitch,
            velocity: DEFAULT_VELOCITY,
            channel: None,
            probability: None,
            ratchet: None,
            micro_timing_ticks: None,
            slide: None,
            pitch_bend_curve: Vec::new(),
            syllable: None,
            phonemes: Vec::new(),
        }
    }

    /// 校验全部取值范围 [MODEL-AST-005]。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.pitch > MIDI_PITCH_MAX {
            return Err(ModelError::PitchOutOfRange {
                value: u16::from(self.pitch),
            });
        }
        if self.velocity > MIDI_VELOCITY_MAX {
            return Err(ModelError::VelocityOutOfRange {
                value: u16::from(self.velocity),
            });
        }
        if let Some(channel) = self.channel
            && channel > MIDI_CHANNEL_MAX
        {
            return Err(ModelError::NoteChannelOutOfRange { channel });
        }
        if let Some(probability) = self.probability {
            if !probability.is_finite()
                || !(PROBABILITY_MIN..=PROBABILITY_MAX).contains(&probability)
            {
                return Err(ModelError::probability_out_of_range(probability));
            }
        }
        if let Some(ratchet) = self.ratchet
            && !(RATCHET_MIN..=RATCHET_MAX).contains(&ratchet)
        {
            return Err(ModelError::RatchetOutOfRange { value: ratchet });
        }
        if let Some(micro_timing) = self.micro_timing_ticks
            && !(-MICRO_TIMING_MAX_ABS..=MICRO_TIMING_MAX_ABS).contains(&micro_timing)
        {
            return Err(ModelError::MicroTimingOutOfRange {
                value: i32::from(micro_timing),
            });
        }
        if self.duration_ticks == 0 {
            return Err(ModelError::ZeroDuration);
        }
        if let Some(slide) = self.slide {
            slide.validate()?;
        }
        self.validate_pitch_bend_curve()?;
        Ok(())
    }

    /// 弯音曲线的**形状**校验（`ADR-0012` D2/D3 的机械那一半；D4 自 2026-10-25 裁决改成
    fn validate_pitch_bend_curve(&self) -> Result<(), ModelError> {
        validate_pitch_bend_curve(&self.pitch_bend_curve)
    }

    /// **确定性**概率触发判定 [MODEL-AST-005, ARCH-DET-001]。
    #[must_use]
    pub fn triggers(&self, rng_seed: u64) -> bool {
        match self.probability {
            None => true,
            Some(probability) if probability >= 1.0 => true,
            Some(probability) if probability <= 0.0 => false,
            Some(probability) => {
                let unit = trigger_unit_interval(rng_seed, self.id);
                unit < f64::from(probability)
            }
        }
    }
}

/// 校验一条弯音曲线的**形状** —— `ADR-0012` D2／D3 的机械那一半。
pub(crate) fn validate_pitch_bend_curve(curve: &[(u64, i16)]) -> Result<(), ModelError> {
    if curve.is_empty() {
        return Ok(());
    }
    for pair in curve.windows(2) {
        let (previous, _) = pair[0];
        let (tick, _) = pair[1];
        if tick <= previous {
            return Err(ModelError::PitchBendTicksNotAscending { previous, tick });
        }
    }
    for &(tick, cents) in curve {
        if !(-PITCH_BEND_CENTS_MAX_ABS..=PITCH_BEND_CENTS_MAX_ABS).contains(&cents) {
            return Err(ModelError::pitch_bend_out_of_range(i32::from(cents), tick));
        }
    }
    Ok(())
}

impl Default for MidiNote {
    /// 默认音符**本身合法**：中音 C、力度 100、时值一个四分音符、必然触发。
    fn default() -> Self {
        Self::new(EntityId::default(), 0, 60, DEFAULT_DURATION_TICKS)
    }
}

/// 把 `(rng_seed, id)` 稳定映射到 `[0.0, 1.0)`。
#[must_use]
fn trigger_unit_interval(rng_seed: u64, id: EntityId) -> f64 {
    const TWO_POW_53: f64 = 9_007_199_254_740_992.0;
    let mixed = trigger_hash(rng_seed, id);
    let mantissa = mixed >> 11;
    #[allow(clippy::cast_precision_loss)]
    let value = mantissa as f64;
    value / TWO_POW_53
}

/// 对 `(rng_seed, id)` 做 splitmix64 稳定哈希 [MODEL-AST-005, ARCH-DET-001]。
#[must_use]
fn trigger_hash(rng_seed: u64, id: EntityId) -> u64 {
    let raw: u128 = id.as_ulid().0;
    #[allow(clippy::cast_possible_truncation)]
    let low = raw as u64;
    #[allow(clippy::cast_possible_truncation)]
    let high = (raw >> 64) as u64;
    splitmix64(rng_seed ^ splitmix64(low ^ splitmix64(high)))
}

/// splitmix64 位混合函数（Steele et al., 公有领域）。
#[must_use]
pub(crate) const fn splitmix64(seed: u64) -> u64 {
    let z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
