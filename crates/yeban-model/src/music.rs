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

/// 逐音微分音失谐合法绝对值上界（含，单位：音分）：±1200.0 = ±1 个八度。
pub const NOTE_DETUNE_CENTS_MAX_ABS: f32 = 1200.0;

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
    /// 保持：整段保持在起点值，到下一节点才跳变（零阶保持/阶梯尾）。
    Hold,
    /// 阶跃：在起点立即跳到终点值并保持（前向阶跃）。
    Step,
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
            Self::Hold => 0.0,
            Self::Step => 1.0,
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
#[derive(Clone, Debug, PartialEq)]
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
    pub channel: Option<u8>,
    /// 触发概率：`None` = 必然触发；`Some(0.0)` = 永不触发；必须在 0.0..=1.0 且有限。
    pub probability: Option<f32>,
    /// 连击次数 1..=16；`None` 等价于 1。
    pub ratchet: Option<u8>,
    /// 微时值偏移 -240..=240 tick；`None` 等价于 0。
    pub micro_timing_ticks: Option<i16>,
    /// 滑音配置。
    pub slide: Option<SlideConfig>,
    /// 弯音曲线 `(tick, cents)` 序列，按 tick 升序；空表示无弯音。
    pub pitch_bend_curve: Vec<(u64, i16)>,
    /// 歌词音节。
    pub syllable: Option<String>,
    /// 音素序列（歌声合成的对齐输入）。
    pub phonemes: Vec<String>,
    /// 逐音微分音偏移（音分，`-1200.0..=1200.0`）；`None` 等价于 `0.0`。
    pub detune_cents: Option<f32>,
}

impl Serialize for MidiNote {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;

        let has_opt = self.channel.is_some()
            || self.probability.is_some()
            || self.ratchet.is_some()
            || self.micro_timing_ticks.is_some()
            || self.slide.is_some()
            || !self.pitch_bend_curve.is_empty()
            || self.syllable.is_some()
            || !self.phonemes.is_empty()
            || self.detune_cents.is_some();
        if !has_opt {
            let mut state = serializer.serialize_struct("MidiNote", 5)?;
            state.serialize_field("id", &self.id)?;
            state.serialize_field("start_tick", &self.start_tick)?;
            state.serialize_field("duration_ticks", &self.duration_ticks)?;
            state.serialize_field("pitch", &self.pitch)?;
            state.serialize_field("velocity", &self.velocity)?;
            return state.end();
        }
        let len = 5
            + usize::from(self.channel.is_some())
            + usize::from(self.probability.is_some())
            + usize::from(self.ratchet.is_some())
            + usize::from(self.micro_timing_ticks.is_some())
            + usize::from(self.slide.is_some())
            + usize::from(!self.pitch_bend_curve.is_empty())
            + usize::from(self.syllable.is_some())
            + usize::from(!self.phonemes.is_empty())
            + usize::from(self.detune_cents.is_some());
        let mut state = serializer.serialize_struct("MidiNote", len)?;
        state.serialize_field("id", &self.id)?;
        state.serialize_field("start_tick", &self.start_tick)?;
        state.serialize_field("duration_ticks", &self.duration_ticks)?;
        state.serialize_field("pitch", &self.pitch)?;
        state.serialize_field("velocity", &self.velocity)?;
        if let Some(ref v) = self.channel {
            state.serialize_field("channel", v)?;
        }
        if let Some(ref v) = self.probability {
            state.serialize_field("probability", v)?;
        }
        if let Some(ref v) = self.ratchet {
            state.serialize_field("ratchet", v)?;
        }
        if let Some(ref v) = self.micro_timing_ticks {
            state.serialize_field("micro_timing_ticks", v)?;
        }
        if let Some(ref v) = self.slide {
            state.serialize_field("slide", v)?;
        }
        if !self.pitch_bend_curve.is_empty() {
            state.serialize_field("pitch_bend_curve", &self.pitch_bend_curve)?;
        }
        if let Some(ref v) = self.syllable {
            state.serialize_field("syllable", v)?;
        }
        if !self.phonemes.is_empty() {
            state.serialize_field("phonemes", &self.phonemes)?;
        }
        if let Some(ref v) = self.detune_cents {
            state.serialize_field("detune_cents", v)?;
        }
        state.end()
    }
}

impl<'de> Deserialize<'de> for MidiNote {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{self, MapAccess, Visitor};

        enum Field {
            Id,
            StartTick,
            DurationTicks,
            Pitch,
            Velocity,
            Channel,
            Probability,
            Ratchet,
            MicroTimingTicks,
            Slide,
            PitchBendCurve,
            Syllable,
            Phonemes,
            DetuneCents,
            Ignore,
        }

        struct FieldVisitor;

        impl Visitor<'_> for FieldVisitor {
            type Value = Field;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("field identifier")
            }

            #[inline]
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Field, E> {
                Ok(match value {
                    "id" => Field::Id,
                    "start_tick" => Field::StartTick,
                    "duration_ticks" => Field::DurationTicks,
                    "pitch" => Field::Pitch,
                    "velocity" => Field::Velocity,
                    "channel" => Field::Channel,
                    "probability" => Field::Probability,
                    "ratchet" => Field::Ratchet,
                    "micro_timing_ticks" => Field::MicroTimingTicks,
                    "slide" => Field::Slide,
                    "pitch_bend_curve" => Field::PitchBendCurve,
                    "syllable" => Field::Syllable,
                    "phonemes" => Field::Phonemes,
                    "detune_cents" => Field::DetuneCents,
                    _ => Field::Ignore,
                })
            }
        }

        impl<'de> Deserialize<'de> for Field {
            #[inline]
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                deserializer.deserialize_identifier(FieldVisitor)
            }
        }

        struct MidiNoteVisitor;

        impl<'de> Visitor<'de> for MidiNoteVisitor {
            type Value = MidiNote;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("struct MidiNote")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<MidiNote, A::Error> {
                let mut seen = 0u16;
                let mut id = EntityId::default();
                let mut start_tick = 0u64;
                let mut duration_ticks = 0u64;
                let mut pitch = 0u8;
                let mut velocity = 0u8;
                let mut channel = None;
                let mut probability = None;
                let mut ratchet = None;
                let mut micro_timing_ticks = None;
                let mut slide = None;
                let mut pitch_bend_curve = Vec::new();
                let mut syllable = None;
                let mut phonemes = Vec::new();
                let mut detune_cents = None;

                while let Some(key) = map.next_key::<Field>()? {
                    match key {
                        Field::Id => {
                            if seen & (1 << 0) != 0 {
                                return Err(de::Error::duplicate_field("id"));
                            }
                            seen |= 1 << 0;
                            id = map.next_value()?;
                        }
                        Field::StartTick => {
                            if seen & (1 << 1) != 0 {
                                return Err(de::Error::duplicate_field("start_tick"));
                            }
                            seen |= 1 << 1;
                            start_tick = map.next_value()?;
                        }
                        Field::DurationTicks => {
                            if seen & (1 << 2) != 0 {
                                return Err(de::Error::duplicate_field("duration_ticks"));
                            }
                            seen |= 1 << 2;
                            duration_ticks = map.next_value()?;
                        }
                        Field::Pitch => {
                            if seen & (1 << 3) != 0 {
                                return Err(de::Error::duplicate_field("pitch"));
                            }
                            seen |= 1 << 3;
                            pitch = map.next_value()?;
                        }
                        Field::Velocity => {
                            if seen & (1 << 4) != 0 {
                                return Err(de::Error::duplicate_field("velocity"));
                            }
                            seen |= 1 << 4;
                            velocity = map.next_value()?;
                        }
                        Field::Channel => {
                            if seen & (1 << 5) != 0 {
                                return Err(de::Error::duplicate_field("channel"));
                            }
                            seen |= 1 << 5;
                            channel = map.next_value()?;
                        }
                        Field::Probability => {
                            if seen & (1 << 6) != 0 {
                                return Err(de::Error::duplicate_field("probability"));
                            }
                            seen |= 1 << 6;
                            probability = map.next_value()?;
                        }
                        Field::Ratchet => {
                            if seen & (1 << 7) != 0 {
                                return Err(de::Error::duplicate_field("ratchet"));
                            }
                            seen |= 1 << 7;
                            ratchet = map.next_value()?;
                        }
                        Field::MicroTimingTicks => {
                            if seen & (1 << 8) != 0 {
                                return Err(de::Error::duplicate_field("micro_timing_ticks"));
                            }
                            seen |= 1 << 8;
                            micro_timing_ticks = map.next_value()?;
                        }
                        Field::Slide => {
                            if seen & (1 << 9) != 0 {
                                return Err(de::Error::duplicate_field("slide"));
                            }
                            seen |= 1 << 9;
                            slide = map.next_value()?;
                        }
                        Field::PitchBendCurve => {
                            if seen & (1 << 10) != 0 {
                                return Err(de::Error::duplicate_field("pitch_bend_curve"));
                            }
                            seen |= 1 << 10;
                            pitch_bend_curve = map.next_value()?;
                        }
                        Field::Syllable => {
                            if seen & (1 << 11) != 0 {
                                return Err(de::Error::duplicate_field("syllable"));
                            }
                            seen |= 1 << 11;
                            syllable = map.next_value()?;
                        }
                        Field::Phonemes => {
                            if seen & (1 << 12) != 0 {
                                return Err(de::Error::duplicate_field("phonemes"));
                            }
                            seen |= 1 << 12;
                            phonemes = map.next_value()?;
                        }
                        Field::DetuneCents => {
                            if seen & (1 << 13) != 0 {
                                return Err(de::Error::duplicate_field("detune_cents"));
                            }
                            seen |= 1 << 13;
                            detune_cents = map.next_value()?;
                        }
                        Field::Ignore => {
                            let _ = map.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }
                const REQUIRED: u16 = 0b1_1111;
                if seen & REQUIRED != REQUIRED {
                    if seen & (1 << 0) == 0 {
                        return Err(de::Error::missing_field("id"));
                    }
                    if seen & (1 << 1) == 0 {
                        return Err(de::Error::missing_field("start_tick"));
                    }
                    if seen & (1 << 2) == 0 {
                        return Err(de::Error::missing_field("duration_ticks"));
                    }
                    if seen & (1 << 3) == 0 {
                        return Err(de::Error::missing_field("pitch"));
                    }
                    return Err(de::Error::missing_field("velocity"));
                }
                Ok(MidiNote {
                    id,
                    start_tick,
                    duration_ticks,
                    pitch,
                    velocity,
                    channel,
                    probability,
                    ratchet,
                    micro_timing_ticks,
                    slide,
                    pitch_bend_curve,
                    syllable,
                    phonemes,
                    detune_cents,
                })
            }
        }

        const FIELDS: &[&str] = &[
            "id",
            "start_tick",
            "duration_ticks",
            "pitch",
            "velocity",
            "channel",
            "probability",
            "ratchet",
            "micro_timing_ticks",
            "slide",
            "pitch_bend_curve",
            "syllable",
            "phonemes",
            "detune_cents",
        ];
        deserializer.deserialize_struct("MidiNote", FIELDS, MidiNoteVisitor)
    }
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
            detune_cents: None,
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
        if let Some(probability) = self.probability
            && (!probability.is_finite()
                || !(PROBABILITY_MIN..=PROBABILITY_MAX).contains(&probability))
        {
            return Err(ModelError::probability_out_of_range(probability));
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
        if self.start_tick > crate::project::MAX_TIMELINE_TICK {
            return Err(ModelError::TimelineTickOutOfRange {
                field: "note.start_tick",
                value: self.start_tick,
                max: crate::project::MAX_TIMELINE_TICK,
            });
        }
        if self.duration_ticks > crate::project::MAX_TIMELINE_TICK {
            return Err(ModelError::TimelineTickOutOfRange {
                field: "note.duration_ticks",
                value: self.duration_ticks,
                max: crate::project::MAX_TIMELINE_TICK,
            });
        }
        if let Some(ref syllable) = self.syllable
            && syllable.len() > crate::project::MAX_NOTE_SYLLABLE_BYTES
        {
            return Err(ModelError::NoteTextTooLong {
                field: "note.syllable",
                len: syllable.len(),
                max: crate::project::MAX_NOTE_SYLLABLE_BYTES,
            });
        }
        if self.phonemes.len() > crate::project::MAX_NOTE_PHONEMES {
            return Err(ModelError::NoteTextTooLong {
                field: "note.phonemes",
                len: self.phonemes.len(),
                max: crate::project::MAX_NOTE_PHONEMES,
            });
        }
        for phoneme in &self.phonemes {
            if phoneme.len() > crate::project::MAX_NOTE_PHONEME_BYTES {
                return Err(ModelError::NoteTextTooLong {
                    field: "note.phonemes[]",
                    len: phoneme.len(),
                    max: crate::project::MAX_NOTE_PHONEME_BYTES,
                });
            }
        }
        if let Some(detune) = self.detune_cents
            && (!detune.is_finite()
                || !(-NOTE_DETUNE_CENTS_MAX_ABS..=NOTE_DETUNE_CENTS_MAX_ABS).contains(&detune))
        {
            return Err(ModelError::NoteDetuneOutOfRange {
                value: f64::from(detune),
            });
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

#[cfg(test)]
mod curve_hold_step_tests {
    use super::CurveType;

    #[test]
    fn hold_and_step_are_opposite_staircases() {
        assert_eq!(CurveType::Linear.ease(0.5), 0.5);
        assert_eq!(CurveType::Hold.ease(0.0), 0.0);
        assert_eq!(CurveType::Hold.ease(0.5), 0.0);
        assert_eq!(CurveType::Hold.ease(1.0), 0.0);
        assert_eq!(CurveType::Step.ease(0.0), 1.0);
        assert_eq!(CurveType::Step.ease(0.5), 1.0);
        assert_eq!(CurveType::Step.ease(1.0), 1.0);
    }
}
