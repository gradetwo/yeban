//! 实时侧**参数目标表**：`EngineEvent::SetParam` → 逐样本平滑增益。

use yeban_dsp::smoothing::{DEFAULT_TIME_CONSTANT_S, ParamSmoother};
use yeban_model::EntityId;

use crate::ring::ParamAddress;

/// 音轨**输出增益乘子**的槽位号。
pub const TRACK_GAIN_SLOT: u16 = 0;

/// **主总线输出增益乘子**的槽位号（本票新增，见模块文档 §2.3）。
pub const MASTER_GAIN_SLOT: u16 = 1;

/// **逐轨声相左增益**的槽位号（裁决 P4=(b)，自动化接线的最后一块）。
pub const TRACK_PAN_LEFT_SLOT: u16 = 2;

/// **逐轨声相右增益**的槽位号（与 [`TRACK_PAN_LEFT_SLOT`] 成对，语义相同）。
pub const TRACK_PAN_RIGHT_SLOT: u16 = 3;

/// ⭐ **逐边发送量**的槽位号（任务单 `#261`）。
pub const SEND_GAIN_SLOT: u16 = 4;

/// ⭐ **通道条输出增益**（设备参数 `output_gain_db`）的槽位号（S1 第一片）。
pub const STRIP_OUTPUT_GAIN_SLOT: u16 = 5;

/// ⭐ **主总线声相左增益**的槽位号（T-FIX-537）。
pub const MASTER_PAN_LEFT_SLOT: u16 = 6;

/// **主总线声相右增益**的槽位号（与 [`MASTER_PAN_LEFT_SLOT`] 成对，语义相同）。
pub const MASTER_PAN_RIGHT_SLOT: u16 = 7;

/// 通道条通用字段自动化槽位基址（`0x1000..0x1040`，覆盖全部 [`yeban_dsp::device_param::StripField`]）。
pub const STRIP_FIELD_SLOT_BASE: u16 = 0x1000;
/// 混响字段自动化槽位基址（`0x1100..0x1110`）。
pub const REVERB_FIELD_SLOT_BASE: u16 = 0x1100;
/// 卷积混响字段自动化槽位基址（`0x1200..0x1210`）。
pub const CONV_FIELD_SLOT_BASE: u16 = 0x1200;
/// 乒乓延迟字段自动化槽位基址（`0x1300..0x1310`）。
pub const DELAY_FIELD_SLOT_BASE: u16 = 0x1300;
/// 调制效果字段自动化槽位基址（`0x1400..0x1410`）。
pub const MOD_FIELD_SLOT_BASE: u16 = 0x1400;
/// 采样延迟字段自动化槽位基址（`0x1500..0x1510`）。
pub const SAMPLE_DELAY_FIELD_SLOT_BASE: u16 = 0x1500;
/// 磁带饱和字段自动化槽位基址（`0x1600..0x1620`）。
pub const TAPE_FIELD_SLOT_BASE: u16 = 0x1600;
/// 削波器字段自动化槽位基址（`0x1700..0x1710`）。
pub const CLIPPER_FIELD_SLOT_BASE: u16 = 0x1700;
/// 实时自动化槽基址：噪声门 / 侧链闪避器（`NoiseGateParams`）。
pub const GATE_FIELD_SLOT_BASE: u16 = 0x1800;
/// 吉他箱头与箱体字段自动化槽位基址（`0x1900..0x1910`）。
pub const AMP_CAB_FIELD_SLOT_BASE: u16 = 0x1900;
/// 三段多频段压缩字段自动化槽位基址（`0x1A00..0x1A20`）。
pub const MULTIBAND_COMP_FIELD_SLOT_BASE: u16 = 0x1A00;
/// 齿音消除器字段自动化槽位基址（`0x1B00..0x1B10`）。
pub const DEESSER_FIELD_SLOT_BASE: u16 = 0x1B00;
/// 自动人声推子字段自动化槽位基址（`0x1C00..0x1C10`，不含影响 PDC 延迟的 `LookaheadMs`）。
pub const VOCAL_RIDER_FIELD_SLOT_BASE: u16 = 0x1C00;
/// 人声移调与共振峰字段自动化槽位基址（`0x1D00..0x1D10`）。
pub const VOCAL_SHIFTER_FIELD_SLOT_BASE: u16 = 0x1D00;
/// 带通谐波激励器字段自动化槽位基址（`0x1E00..0x1E10`）。
pub const EXCITER_FIELD_SLOT_BASE: u16 = 0x1E00;
/// 限幅器（`InsertLimiter`）实时参数槽位起始号（`0x1F00..0x1F10`）。
pub const LIMITER_FIELD_SLOT_BASE: u16 = 0x1F00;
/// 瞬态塑形器（`TransientShaper`）实时参数槽位起始号（`0x1F10..0x1F20`）。
pub const TRANSIENT_FIELD_SLOT_BASE: u16 = 0x1F10;
/// 位深/降采样粉碎器（`BitCrusher`）实时参数槽位起始号（`0x1F20..0x1F30`）。
pub const CRUSHER_FIELD_SLOT_BASE: u16 = 0x1F20;
/// 模拟底噪/黑胶爆裂（`NoiseSource`）实时参数槽位起始号（`0x1F30..0x1F40`）。
pub const NOISE_FIELD_SLOT_BASE: u16 = 0x1F30;
/// 梳状谐振器（`CombResonator`）实时参数槽位起始号（`0x1F40..0x1F50`）。
pub const COMB_FIELD_SLOT_BASE: u16 = 0x1F40;
/// 实时 MIDI CC 自动化槽位基址（`0x2000..0x2080`，对应 CC 0..=127）。
pub const MIDI_CC_SLOT_BASE: u16 = 0x2000;

const STRIP_FIELDS: &[yeban_dsp::device_param::StripField] =
    yeban_dsp::device_param::StripField::ALL;

const REVERB_FIELDS: [yeban_dsp::device_param::ReverbField; 9] = {
    use yeban_dsp::device_param::ReverbField as F;
    [
        F::Size,
        F::Damp,
        F::Wet,
        F::Predelay,
        F::Kind,
        F::Decay,
        F::Duck,
        F::GateS,
        F::Shimmer,
    ]
};

const CONV_FIELDS: [yeban_dsp::device_param::ConvolutionField; 5] = {
    use yeban_dsp::device_param::ConvolutionField as F;
    [F::PreDelay, F::Dry, F::Wet, F::IrGainDb, F::WetTrimDb]
};

const DELAY_DIRECT_FIELDS: [yeban_dsp::device_param::DelayField; 7] = {
    use yeban_dsp::device_param::DelayField as F;
    [
        F::TimeS,
        F::Feedback,
        F::Mix,
        F::Damp,
        F::PingPong,
        F::OutputDb,
        F::CeilingDb,
    ]
};

const MOD_FIELDS: [yeban_dsp::device_param::ModulationField; 8] = {
    use yeban_dsp::device_param::ModulationField as F;
    [
        F::RateHz,
        F::DepthMs,
        F::DelayMs,
        F::Feedback,
        F::Mix,
        F::StereoPhase,
        F::OutputDb,
        F::CeilingDb,
    ]
};

const SAMPLE_DELAY_FIELDS: [yeban_dsp::device_param::SampleDelayField; 4] = {
    use yeban_dsp::device_param::SampleDelayField as F;
    [F::Samples, F::Invert, F::FracSamples, F::Cyclic]
};

const TAPE_FIELDS: [yeban_dsp::device_param::TapeField; 12] = {
    use yeban_dsp::device_param::TapeField as F;
    [
        F::Drive,
        F::Mix,
        F::TrimDb,
        F::HfHz,
        F::Asym,
        F::WowRateHz,
        F::WowDepthMs,
        F::FlutterRateHz,
        F::FlutterDepthMs,
        F::Seed,
        F::ExciterLoHz,
        F::ExciterHiHz,
    ]
};

/// 将通道条字段编码为实时参数槽位号（`OutputGainDb` 保持旧槽位 [`STRIP_OUTPUT_GAIN_SLOT`]）。
#[must_use]
pub fn encode_strip_field(field: yeban_dsp::device_param::StripField) -> u16 {
    if field == yeban_dsp::device_param::StripField::OutputGainDb {
        return STRIP_OUTPUT_GAIN_SLOT;
    }
    let idx = STRIP_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    STRIP_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码通道条通用字段（不含旧 [`STRIP_OUTPUT_GAIN_SLOT`]）。
#[must_use]
pub fn decode_strip_field(slot: u16) -> Option<yeban_dsp::device_param::StripField> {
    let offset = slot.checked_sub(STRIP_FIELD_SLOT_BASE)?;
    STRIP_FIELDS.get(usize::from(offset)).copied()
}

/// 将混响字段编码为实时参数槽位号。
#[must_use]
pub fn encode_reverb_field(field: yeban_dsp::device_param::ReverbField) -> u16 {
    let idx = REVERB_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    REVERB_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码混响字段。
#[must_use]
pub fn decode_reverb_field(slot: u16) -> Option<yeban_dsp::device_param::ReverbField> {
    let offset = slot.checked_sub(REVERB_FIELD_SLOT_BASE)?;
    REVERB_FIELDS.get(usize::from(offset)).copied()
}

/// 将卷积混响字段编码为实时参数槽位号。
#[must_use]
pub fn encode_conv_field(field: yeban_dsp::device_param::ConvolutionField) -> u16 {
    let idx = CONV_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    CONV_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码卷积混响字段。
#[must_use]
pub fn decode_conv_field(slot: u16) -> Option<yeban_dsp::device_param::ConvolutionField> {
    let offset = slot.checked_sub(CONV_FIELD_SLOT_BASE)?;
    CONV_FIELDS.get(usize::from(offset)).copied()
}

/// 将延迟直接字段编码为实时参数槽位号（`Sync*` 同步字段暂不直写实时 `DelayParams`）。
#[must_use]
pub fn encode_delay_field(field: yeban_dsp::device_param::DelayField) -> Option<u16> {
    let idx = DELAY_DIRECT_FIELDS.iter().position(|&f| f == field)?;
    Some(DELAY_FIELD_SLOT_BASE + (idx as u16))
}

/// 从槽位号解码延迟直接字段。
#[must_use]
pub fn decode_delay_field(slot: u16) -> Option<yeban_dsp::device_param::DelayField> {
    let offset = slot.checked_sub(DELAY_FIELD_SLOT_BASE)?;
    DELAY_DIRECT_FIELDS.get(usize::from(offset)).copied()
}

/// 将调制效果字段编码为实时参数槽位号。
#[must_use]
pub fn encode_mod_field(field: yeban_dsp::device_param::ModulationField) -> u16 {
    let idx = MOD_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    MOD_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码调制效果字段。
#[must_use]
pub fn decode_mod_field(slot: u16) -> Option<yeban_dsp::device_param::ModulationField> {
    let offset = slot.checked_sub(MOD_FIELD_SLOT_BASE)?;
    MOD_FIELDS.get(usize::from(offset)).copied()
}

/// 将采样延迟字段编码为实时参数槽位号。
#[must_use]
pub fn encode_sample_delay_field(field: yeban_dsp::device_param::SampleDelayField) -> u16 {
    let idx = SAMPLE_DELAY_FIELDS
        .iter()
        .position(|&f| f == field)
        .unwrap_or(0);
    SAMPLE_DELAY_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码采样延迟字段。
#[must_use]
pub fn decode_sample_delay_field(slot: u16) -> Option<yeban_dsp::device_param::SampleDelayField> {
    let offset = slot.checked_sub(SAMPLE_DELAY_FIELD_SLOT_BASE)?;
    SAMPLE_DELAY_FIELDS.get(usize::from(offset)).copied()
}

/// 将磁带饱和字段编码为实时参数槽位号。
#[must_use]
pub fn encode_tape_field(field: yeban_dsp::device_param::TapeField) -> u16 {
    let idx = TAPE_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    TAPE_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码磁带饱和字段。
#[must_use]
pub fn decode_tape_field(slot: u16) -> Option<yeban_dsp::device_param::TapeField> {
    let offset = slot.checked_sub(TAPE_FIELD_SLOT_BASE)?;
    TAPE_FIELDS.get(usize::from(offset)).copied()
}

const CLIPPER_FIELDS: [yeban_dsp::device_param::ClipperField; 7] = {
    use yeban_dsp::device_param::ClipperField as F;
    [
        F::DriveDb,
        F::CeilingDb,
        F::KneeDb,
        F::Mix,
        F::Oversample,
        F::Curve,
        F::TrimDb,
    ]
};

/// 将削波器字段编码为实时参数槽位号。
#[must_use]
pub fn encode_clipper_field(field: yeban_dsp::device_param::ClipperField) -> u16 {
    let idx = CLIPPER_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    CLIPPER_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码削波器字段。
#[must_use]
pub fn decode_clipper_field(slot: u16) -> Option<yeban_dsp::device_param::ClipperField> {
    let offset = slot.checked_sub(CLIPPER_FIELD_SLOT_BASE)?;
    CLIPPER_FIELDS.get(usize::from(offset)).copied()
}

const AMP_CAB_FIELDS: [yeban_dsp::device_param::AmpCabField; 10] = {
    use yeban_dsp::device_param::AmpCabField as F;
    [
        F::Drive,
        F::BassDb,
        F::MidDb,
        F::TrebleDb,
        F::PresenceDb,
        F::Sag,
        F::CabModel,
        F::OutputDb,
        F::Mix,
        F::CeilingDb,
    ]
};

/// 将吉他箱头/箱体字段编码为实时参数槽位号。
#[must_use]
pub fn encode_amp_cab_field(field: yeban_dsp::device_param::AmpCabField) -> u16 {
    let idx = AMP_CAB_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    AMP_CAB_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码吉他箱头/箱体字段。
#[must_use]
pub fn decode_amp_cab_field(slot: u16) -> Option<yeban_dsp::device_param::AmpCabField> {
    let offset = slot.checked_sub(AMP_CAB_FIELD_SLOT_BASE)?;
    AMP_CAB_FIELDS.get(usize::from(offset)).copied()
}

const MULTIBAND_COMP_FIELDS: [yeban_dsp::device_param::MultibandCompField; 20] = {
    use yeban_dsp::device_param::MultibandCompField as F;
    [
        F::LowCrossoverHz,
        F::HighCrossoverHz,
        F::LowThresholdDb,
        F::LowRatio,
        F::LowGainDb,
        F::MidThresholdDb,
        F::MidRatio,
        F::MidGainDb,
        F::HighThresholdDb,
        F::HighRatio,
        F::HighGainDb,
        F::AttackMs,
        F::ReleaseMs,
        F::Mix,
        F::SoloBand,
        F::SidechainLowOnly,
        F::SidechainBandMask,
        F::SidechainBandLoHz,
        F::SidechainBandHiHz,
        F::SidechainDuckDb,
    ]
};

/// 将三段多频段压缩字段编码为实时参数槽位号。
#[must_use]
pub fn encode_multiband_comp_field(field: yeban_dsp::device_param::MultibandCompField) -> u16 {
    let idx = MULTIBAND_COMP_FIELDS
        .iter()
        .position(|&f| f == field)
        .unwrap_or(0);
    MULTIBAND_COMP_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码三段多频段压缩字段。
#[must_use]
pub fn decode_multiband_comp_field(
    slot: u16,
) -> Option<yeban_dsp::device_param::MultibandCompField> {
    let offset = slot.checked_sub(MULTIBAND_COMP_FIELD_SLOT_BASE)?;
    MULTIBAND_COMP_FIELDS.get(usize::from(offset)).copied()
}

const DEESSER_FIELDS: [yeban_dsp::device_param::DeEsserField; 9] = {
    use yeban_dsp::device_param::DeEsserField as F;
    [
        F::FreqHz,
        F::ThresholdDb,
        F::RangeDb,
        F::Ratio,
        F::SplitBand,
        F::Listen,
        F::Q,
        F::AttackMs,
        F::ReleaseMs,
    ]
};

/// 将齿音消除器字段编码为实时参数槽位号。
#[must_use]
pub fn encode_deesser_field(field: yeban_dsp::device_param::DeEsserField) -> u16 {
    let idx = DEESSER_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    DEESSER_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码齿音消除器字段。
#[must_use]
pub fn decode_deesser_field(slot: u16) -> Option<yeban_dsp::device_param::DeEsserField> {
    let offset = slot.checked_sub(DEESSER_FIELD_SLOT_BASE)?;
    DEESSER_FIELDS.get(usize::from(offset)).copied()
}

const VOCAL_RIDER_DIRECT_FIELDS: [yeban_dsp::device_param::VocalRiderField; 9] = {
    use yeban_dsp::device_param::VocalRiderField as F;
    [
        F::TargetDb,
        F::MaxBoostDb,
        F::MaxCutDb,
        F::GateDb,
        F::SpeedMs,
        F::OutputDb,
        F::Mix,
        F::CeilingDb,
        F::Enabled,
    ]
};

/// 将自动人声推子字段编码为实时参数槽位号（`LookaheadMs` 影响 PDC 延迟，不开放实时直写）。
#[must_use]
pub fn encode_vocal_rider_field(field: yeban_dsp::device_param::VocalRiderField) -> Option<u16> {
    let idx = VOCAL_RIDER_DIRECT_FIELDS.iter().position(|&f| f == field)?;
    Some(VOCAL_RIDER_FIELD_SLOT_BASE + (idx as u16))
}

/// 从槽位号解码自动人声推子字段。
#[must_use]
pub fn decode_vocal_rider_field(slot: u16) -> Option<yeban_dsp::device_param::VocalRiderField> {
    let offset = slot.checked_sub(VOCAL_RIDER_FIELD_SLOT_BASE)?;
    VOCAL_RIDER_DIRECT_FIELDS.get(usize::from(offset)).copied()
}

const VOCAL_SHIFTER_FIELDS: [yeban_dsp::device_param::VocalShifterField; 8] = {
    use yeban_dsp::device_param::VocalShifterField as F;
    [
        F::PitchSt,
        F::DetuneCents,
        F::FormantSt,
        F::FormantLink,
        F::Drive,
        F::OutputDb,
        F::Mix,
        F::CeilingDb,
    ]
};

/// 将人声移调/共振峰字段编码为实时参数槽位号。
#[must_use]
pub fn encode_vocal_shifter_field(field: yeban_dsp::device_param::VocalShifterField) -> u16 {
    let idx = VOCAL_SHIFTER_FIELDS
        .iter()
        .position(|&f| f == field)
        .unwrap_or(0);
    VOCAL_SHIFTER_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码人声移调/共振峰字段。
#[must_use]
pub fn decode_vocal_shifter_field(slot: u16) -> Option<yeban_dsp::device_param::VocalShifterField> {
    let offset = slot.checked_sub(VOCAL_SHIFTER_FIELD_SLOT_BASE)?;
    VOCAL_SHIFTER_FIELDS.get(usize::from(offset)).copied()
}

const EXCITER_FIELDS: [yeban_dsp::device_param::ExciterField; 11] = {
    use yeban_dsp::device_param::ExciterField as F;
    [
        F::LoHz,
        F::HiHz,
        F::DriveDb,
        F::Asym,
        F::Oversample,
        F::OutLoHz,
        F::OutHiHz,
        F::Mix,
        F::TrimDb,
        F::RDelayMs,
        F::CeilingDb,
    ]
};

/// 将带通谐波激励器字段编码为实时参数槽位号。
#[must_use]
pub fn encode_exciter_field(field: yeban_dsp::device_param::ExciterField) -> u16 {
    let idx = EXCITER_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    EXCITER_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码带通谐波激励器字段。
#[must_use]
pub fn decode_exciter_field(slot: u16) -> Option<yeban_dsp::device_param::ExciterField> {
    let offset = slot.checked_sub(EXCITER_FIELD_SLOT_BASE)?;
    EXCITER_FIELDS.get(usize::from(offset)).copied()
}

const LIMITER_DIRECT_FIELDS: [yeban_dsp::device_param::LimiterField; 4] = {
    use yeban_dsp::device_param::LimiterField as F;
    [F::ThresholdDb, F::CeilingDb, F::ReleaseMs, F::TruePeak]
};

/// 将限幅器字段编码为实时参数槽位号（`Lookahead` 影响 PDC 延迟，不开放实时直写）。
#[must_use]
pub fn encode_limiter_field(field: yeban_dsp::device_param::LimiterField) -> Option<u16> {
    let idx = LIMITER_DIRECT_FIELDS.iter().position(|&f| f == field)?;
    Some(LIMITER_FIELD_SLOT_BASE + (idx as u16))
}

/// 从槽位号解码限幅器直接字段。
#[must_use]
pub fn decode_limiter_field(slot: u16) -> Option<yeban_dsp::device_param::LimiterField> {
    let offset = slot.checked_sub(LIMITER_FIELD_SLOT_BASE)?;
    LIMITER_DIRECT_FIELDS.get(usize::from(offset)).copied()
}

const TRANSIENT_FIELDS: [yeban_dsp::device_param::TransientField; 2] = {
    use yeban_dsp::device_param::TransientField as F;
    [F::Attack, F::Sustain]
};

/// 将瞬态塑形器字段编码为实时参数槽位号。
#[must_use]
pub fn encode_transient_field(field: yeban_dsp::device_param::TransientField) -> u16 {
    let idx = TRANSIENT_FIELDS
        .iter()
        .position(|&f| f == field)
        .unwrap_or(0);
    TRANSIENT_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码瞬态塑形器字段。
#[must_use]
pub fn decode_transient_field(slot: u16) -> Option<yeban_dsp::device_param::TransientField> {
    let offset = slot.checked_sub(TRANSIENT_FIELD_SLOT_BASE)?;
    TRANSIENT_FIELDS.get(usize::from(offset)).copied()
}

const CRUSHER_FIELDS: [yeban_dsp::device_param::CrusherField; 7] = {
    use yeban_dsp::device_param::CrusherField as F;
    [
        F::Bits,
        F::Down,
        F::Aa,
        F::Dither,
        F::MakeupDb,
        F::Mix,
        F::CeilingDb,
    ]
};

/// 将位深/降采样粉碎器字段编码为实时参数槽位号。
#[must_use]
pub fn encode_crusher_field(field: yeban_dsp::device_param::CrusherField) -> u16 {
    let idx = CRUSHER_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    CRUSHER_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码位深/降采样粉碎器字段。
#[must_use]
pub fn decode_crusher_field(slot: u16) -> Option<yeban_dsp::device_param::CrusherField> {
    let offset = slot.checked_sub(CRUSHER_FIELD_SLOT_BASE)?;
    CRUSHER_FIELDS.get(usize::from(offset)).copied()
}

const NOISE_FIELDS: [yeban_dsp::device_param::NoiseField; 5] = {
    use yeban_dsp::device_param::NoiseField as F;
    [
        F::Level,
        F::Color,
        F::CrackleDensity,
        F::CrackleLevel,
        F::Seed,
    ]
};

/// 将模拟底噪/黑胶爆裂字段编码为实时参数槽位号。
#[must_use]
pub fn encode_noise_field(field: yeban_dsp::device_param::NoiseField) -> u16 {
    let idx = NOISE_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    NOISE_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码模拟底噪/黑胶爆裂字段。
#[must_use]
pub fn decode_noise_field(slot: u16) -> Option<yeban_dsp::device_param::NoiseField> {
    let offset = slot.checked_sub(NOISE_FIELD_SLOT_BASE)?;
    NOISE_FIELDS.get(usize::from(offset)).copied()
}

const COMB_FIELDS: [yeban_dsp::device_param::CombField; 5] = {
    use yeban_dsp::device_param::CombField as F;
    [F::FreqHz, F::Resonance, F::Mix, F::OutputDb, F::CeilingDb]
};

/// 将梳状谐振器字段编码为实时参数槽位号。
#[must_use]
pub fn encode_comb_field(field: yeban_dsp::device_param::CombField) -> u16 {
    let idx = COMB_FIELDS.iter().position(|&f| f == field).unwrap_or(0);
    COMB_FIELD_SLOT_BASE + (idx as u16)
}

/// 从槽位号解码梳状谐振器字段。
#[must_use]
pub fn decode_comb_field(slot: u16) -> Option<yeban_dsp::device_param::CombField> {
    let offset = slot.checked_sub(COMB_FIELD_SLOT_BASE)?;
    COMB_FIELDS.get(usize::from(offset)).copied()
}

/// 将 MIDI CC（`0..=127`）编码为实时参数槽位号。
#[must_use]
pub const fn encode_midi_cc(cc: u8) -> u16 {
    MIDI_CC_SLOT_BASE + ((cc & 0x7F) as u16)
}

/// 从槽位号解码 MIDI CC 编号（`0..=127`）。
#[must_use]
pub const fn decode_midi_cc(slot: u16) -> Option<u8> {
    if slot >= MIDI_CC_SLOT_BASE && slot < MIDI_CC_SLOT_BASE + 128 {
        Some((slot - MIDI_CC_SLOT_BASE) as u8)
    } else {
        None
    }
}

/// 发送量槽位表的容量（`#261` 裁决 1）。///
pub const SEND_SLOTS: usize = 64;

/// 参数目标表的**默认**槽位数：与声部池的默认轨道数**同一个事实源**。
pub const PARAM_SLOTS: usize = crate::synth::DEFAULT_TRACK_SLOTS;

/// 一条 `SetParam` 事件的裁决结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamOutcome {
    /// 被接受：该轨的增益乘子目标已更新（值可能在平滑中）。
    Accepted,
    /// 值非法（非有限 / 负数）⇒ 目标值保持不变。
    Rejected,
    /// 地址在本表里没有映射（槽位号不是 [`TRACK_GAIN_SLOT`]／实体是主总线）。
    Unmapped,
    /// 槽位表已满，没能为该实体分配槽位。
    Full,
}

/// 实时侧的**参数目标表**：实体 → 一个逐样本平滑的增益乘子。
pub struct ParamTable {
    /// 已分配的槽位：`(实体, 是否已收到过被接受的目标)`。
    slots: Box<[(EntityId, bool)]>,
    /// 每个槽位的平滑器。初值 `1.0`（恒等）。长度恒等于 [`Self::slots`]。
    gains: Box<[ParamSmoother]>,
    /// 已分配的槽位数（只增不减，见模块文档 §4）。
    len: usize,
    /// **主总线**增益乘子的平滑器（与逐轨槽位分开的一格，见模块文档 §2.3）。
    master: ParamSmoother,
    /// 主总线槽位是否收到过**被接受的**目标（假 = [`Self::apply_master`] 走恒等快路径）。
    master_armed: bool,
    /// 当前采样率（Hz），惰性分配槽位时用来建平滑器。
    sample_rate: f32,
    /// 累计被增益乘过的帧数（**见证**：参数真的改变了音频）。
    gain_frames: u64,
    /// 累计被**主总线**增益乘子乘过的帧数（与 [`Self::gain_frames`] 分开记账）。
    master_frames: u64,
    /// 累计被忽略的非法值事件数。
    rejections: u64,
    /// 累计未映射的地址事件数。
    unmapped: u64,
    /// 累计因槽位表满而未分配的事件数。
    capacity_drops: u64,
}

impl ParamTable {
    /// 构造：按给定采样率建满 [`PARAM_SLOTS`] 个逐轨平滑器 ＋ 一个主总线平滑器
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        Self::with_slots(sample_rate, PARAM_SLOTS)
    }

    /// 构造：按**指定**槽位数建满逐轨平滑器 ＋ 一个主总线平滑器（**构造期**）。
    #[must_use]
    pub fn with_slots(sample_rate: f32, slots: usize) -> Self {
        let slots = slots.max(1);
        let mut gains = vec![ParamSmoother::new(sample_rate, DEFAULT_TIME_CONSTANT_S); slots]
            .into_boxed_slice();
        for gain in &mut gains {
            gain.snap_to(1.0);
        }
        let mut master = ParamSmoother::new(sample_rate, DEFAULT_TIME_CONSTANT_S);
        master.snap_to(1.0);
        Self {
            slots: vec![(EntityId::default(), false); slots].into_boxed_slice(),
            gains,
            len: 0,
            master,
            master_armed: false,
            sample_rate,
            gain_frames: 0,
            master_frames: 0,
            rejections: 0,
            unmapped: 0,
            capacity_drops: 0,
        }
    }

    /// 快照边界：把采样率同步给**全部**平滑器（`α` 随之重算，含 `exp`）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        if sample_rate == self.sample_rate {
            return;
        }
        self.sample_rate = sample_rate;
        for gain in &mut self.gains[..self.len] {
            gain.set_sample_rate(sample_rate);
        }
        self.master.set_sample_rate(sample_rate);
    }

    /// 事件边界：处理一条 `SetParam`（见模块文档 §2 的裁决表）。
    pub fn accept(&mut self, address: ParamAddress, value: f32, master: EntityId) -> ParamOutcome {
        let expected_slot = if address.entity == master {
            MASTER_GAIN_SLOT
        } else {
            TRACK_GAIN_SLOT
        };
        if address.slot != expected_slot {
            self.unmapped = self.unmapped.wrapping_add(1);
            return ParamOutcome::Unmapped;
        }
        if !value.is_finite() || value < 0.0 {
            self.rejections = self.rejections.wrapping_add(1);
            return ParamOutcome::Rejected;
        }
        if address.entity == master {
            self.master_armed = true;
            self.master.set_target(value);
            return ParamOutcome::Accepted;
        }
        let index = match self.index_of(address.entity) {
            Some(index) => index,
            None => {
                if self.len >= self.slots.len() {
                    self.capacity_drops = self.capacity_drops.wrapping_add(1);
                    return ParamOutcome::Full;
                }
                let index = self.len;
                self.slots[index] = (address.entity, true);
                self.gains[index] = ParamSmoother::new(self.sample_rate, DEFAULT_TIME_CONSTANT_S);
                self.gains[index].snap_to(1.0);
                self.len += 1;
                index
            }
        };
        self.slots[index].1 = true;
        self.gains[index].set_target(value);
        ParamOutcome::Accepted
    }

    /// 本实体当前是不是**恒等**（没有槽位，或增益已吸附在 `1.0`）。
    #[must_use]
    pub fn is_identity(&self, entity: EntityId) -> bool {
        match self.index_of(entity) {
            Some(index) => {
                let gain = &self.gains[index];
                gain.is_settled() && gain.value() == 1.0
            }
            None => true,
        }
    }

    /// ⭐ stage 7：**一对声道共用同一条增益曲线**（⛔ 不让平滑器推进两次）。
    pub fn apply_pair(&mut self, entity: EntityId, left: &mut [f32], right: &mut [f32]) -> u64 {
        let Some(index) = self.index_of(entity) else {
            return 0;
        };
        let gain = &mut self.gains[index];
        if gain.is_settled() && gain.value() == 1.0 {
            return 0;
        }
        let frames = left.len().min(right.len());
        for (l, r) in left[..frames].iter_mut().zip(right[..frames].iter_mut()) {
            let value = gain.process();
            *l *= value;
            *r *= value;
        }
        self.gain_frames = self.gain_frames.wrapping_add(frames as u64);
        frames as u64
    }

    /// 逐样本：把本实体的增益乘子乘进 `out`，返回**被乘过的帧数**。
    pub fn apply(&mut self, entity: EntityId, out: &mut [f32]) -> u64 {
        let Some(index) = self.index_of(entity) else {
            return 0;
        };
        let gain = &mut self.gains[index];
        if gain.is_settled() && gain.value() == 1.0 {
            return 0;
        }
        for sample in out.iter_mut() {
            *sample *= gain.process();
        }
        let frames = out.len() as u64;
        self.gain_frames = self.gain_frames.wrapping_add(frames);
        frames
    }

    /// 逐样本：把**主总线**增益乘子乘进左右两条声道，返回**被乘过的帧数**。
    pub fn apply_master(&mut self, left: &mut [f32], right: &mut [f32]) -> u64 {
        if !self.master_armed {
            return 0;
        }
        let gain = &mut self.master;
        if gain.is_settled() && gain.value() == 1.0 {
            return 0;
        }
        let frames = left.len().min(right.len());
        for (l, r) in left[..frames].iter_mut().zip(right[..frames].iter_mut()) {
            let value = gain.process();
            *l *= value;
            *r *= value;
        }
        self.master_frames = self.master_frames.wrapping_add(frames as u64);
        frames as u64
    }

    /// 线性搜索实体的槽位（至多 [`PARAM_SLOTS`] 项，无分配）。
    fn index_of(&self, entity: EntityId) -> Option<usize> {
        self.slots[..self.len]
            .iter()
            .position(|(id, _)| *id == entity)
    }

    /// 已分配的槽位数（判据读它来证明"事件真的建了槽位"）。
    #[must_use]
    pub const fn slot_count(&self) -> usize {
        self.len
    }

    /// 某实体当前的目标值（`None` = 本表里没有它的槽位）。
    #[must_use]
    pub fn target(&self, entity: EntityId) -> Option<f32> {
        self.index_of(entity)
            .map(|index| self.gains[index].target())
    }

    /// 某实体当前的平滑输出值（`None` = 本表里没有它的槽位）。
    #[must_use]
    pub fn gain(&self, entity: EntityId) -> Option<f32> {
        self.index_of(entity).map(|index| self.gains[index].value())
    }

    /// 累计被增益乘过的帧数（见模块文档 §3 的**见证**口径）。
    #[must_use]
    pub const fn gain_frames(&self) -> u64 {
        self.gain_frames
    }

    /// 累计被忽略的非法值事件数（非有限 / 负数）。
    #[must_use]
    pub const fn rejections(&self) -> u64 {
        self.rejections
    }

    /// 累计未映射的地址事件数（槽位号与实体不匹配，见模块文档 §2）。
    #[must_use]
    pub const fn unmapped(&self) -> u64 {
        self.unmapped
    }

    /// 累计因槽位表满而未分配的事件数。
    #[must_use]
    pub const fn capacity_drops(&self) -> u64 {
        self.capacity_drops
    }

    /// 主总线槽位是否收到过**被接受的**目标（见模块文档 §2.3）。
    #[must_use]
    pub const fn master_armed(&self) -> bool {
        self.master_armed
    }

    /// 主总线增益乘子的**目标值**（没收到过目标时是恒等值 `1.0`）。
    #[must_use]
    pub const fn master_target(&self) -> f32 {
        self.master.target()
    }

    /// 主总线增益乘子的**当前平滑输出值**（同上口径）。
    #[must_use]
    pub const fn master_gain(&self) -> f32 {
        self.master.value()
    }

    /// 累计被**主总线**增益乘子乘过的帧数（**见证**：主总线上的参数真的改变了音频）。
    #[must_use]
    pub const fn master_gain_frames(&self) -> u64 {
        self.master_frames
    }
}

impl Default for ParamTable {
    /// 缺省采样率 `48 kHz`（与引擎其它"还没有快照时"的初值同口径）。
    fn default() -> Self {
        Self::new(yeban_dsp::DEFAULT_SAMPLE_RATE_F32)
    }
}

impl core::fmt::Debug for ParamTable {
    /// 只打印**可读的读数**（不为 [`PARAM_SLOTS`] 个平滑器刷屏）。
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ParamTable")
            .field("slots", &self.len)
            .field("gain_frames", &self.gain_frames)
            .field("master_armed", &self.master_armed)
            .field("master_gain", &self.master.value())
            .field("master_gain_frames", &self.master_frames)
            .field("rejections", &self.rejections)
            .field("unmapped", &self.unmapped)
            .field("capacity_drops", &self.capacity_drops)
            .finish()
    }
}

/// 噪声门 / 侧链闪避器的实时可自动化参数字段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateField {
    /// 开门阈值（dBFS）。
    ThresholdDb = 0,
    /// 最大衰减下限（dB）。
    RangeDb = 1,
    /// 扩展/关门斜率比率。
    Ratio = 2,
    /// 起振开门时间（秒）。
    AttackS = 3,
    /// 保持时间（秒）。
    HoldS = 4,
    /// 释放关门时间（秒）。
    ReleaseS = 5,
    /// 工作模式（0=Gate, 1=Expander, 2=Ducker）。
    Mode = 6,
    /// 侧链高通截止频率（Hz，`<= 20` 旁通）。
    HpfHz = 7,
    /// 侧链低通截止频率（Hz，`>= 20000` 旁通）。
    LpfHz = 8,
    /// 关门迟滞量（dB）。
    HysteresisDb = 9,
}

impl GateField {
    /// 与 dsp 唯一拼写表（`yeban_dsp::device_param::GateField`）的字段对应。
    const fn to_dsp(self) -> yeban_dsp::device_param::GateField {
        use yeban_dsp::device_param::GateField as D;
        match self {
            Self::ThresholdDb => D::ThresholdDb,
            Self::RangeDb => D::RangeDb,
            Self::Ratio => D::Ratio,
            Self::AttackS => D::AttackS,
            Self::HoldS => D::HoldS,
            Self::ReleaseS => D::ReleaseS,
            Self::Mode => D::Mode,
            Self::HpfHz => D::HpfHz,
            Self::LpfHz => D::LpfHz,
            Self::HysteresisDb => D::HysteresisDb,
        }
    }

    const fn from_dsp(field: yeban_dsp::device_param::GateField) -> Self {
        use yeban_dsp::device_param::GateField as D;
        match field {
            D::ThresholdDb => Self::ThresholdDb,
            D::RangeDb => Self::RangeDb,
            D::Ratio => Self::Ratio,
            D::AttackS => Self::AttackS,
            D::HoldS => Self::HoldS,
            D::ReleaseS => Self::ReleaseS,
            D::Mode => Self::Mode,
            D::HpfHz => Self::HpfHz,
            D::LpfHz => Self::LpfHz,
            D::HysteresisDb => Self::HysteresisDb,
        }
    }

    /// 从模型参数名映射噪声门字段（snake / dotted 双认，拼写表只在 dsp 一处）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        yeban_dsp::device_param::GateField::from_name(name).map(Self::from_dsp)
    }

    /// 把实时自动化数值写回 `NoiseGateParams`。
    pub fn store(self, params: &mut yeban_dsp::gate::NoiseGateParams, value: f32) {
        self.to_dsp().store(params, value);
    }
}

/// 将 `GateField` 编码为 `ParamAddress.slot`。
#[must_use]
pub const fn encode_gate_field(field: GateField) -> u16 {
    GATE_FIELD_SLOT_BASE + (field as u16)
}

/// 将 `ParamAddress.slot` 解码为 `GateField`。
#[must_use]
pub const fn decode_gate_field(slot: u16) -> Option<GateField> {
    let Some(offset) = slot.checked_sub(GATE_FIELD_SLOT_BASE) else {
        return None;
    };
    match offset {
        0 => Some(GateField::ThresholdDb),
        1 => Some(GateField::RangeDb),
        2 => Some(GateField::Ratio),
        3 => Some(GateField::AttackS),
        4 => Some(GateField::HoldS),
        5 => Some(GateField::ReleaseS),
        6 => Some(GateField::Mode),
        7 => Some(GateField::HpfHz),
        8 => Some(GateField::LpfHz),
        9 => Some(GateField::HysteresisDb),
        _ => None,
    }
}

#[cfg(test)]
mod gate_field_tests {
    use super::*;

    #[test]
    fn strip_field_encode_decode_covers_all_fields() {
        for &field in yeban_dsp::device_param::StripField::ALL {
            let slot = encode_strip_field(field);
            if field == yeban_dsp::device_param::StripField::OutputGainDb {
                assert_eq!(slot, STRIP_OUTPUT_GAIN_SLOT);
                continue;
            }
            assert_eq!(
                decode_strip_field(slot),
                Some(field),
                "StripField::{field:?} 必须能往返编解码，不得退化为 slot 0"
            );
        }
    }

    #[test]
    fn gate_field_encode_decode_roundtrip() {
        let fields = [
            (
                "gate.threshold_db",
                "gate_threshold_db",
                GateField::ThresholdDb,
            ),
            ("gate.range_db", "gate_range_db", GateField::RangeDb),
            ("gate.ratio", "gate_ratio", GateField::Ratio),
            ("gate.attack_s", "gate_attack_s", GateField::AttackS),
            ("gate.hold_s", "gate_hold_s", GateField::HoldS),
            ("gate.release_s", "gate_release_s", GateField::ReleaseS),
            ("gate.mode", "gate_mode", GateField::Mode),
            ("gate.hpf_hz", "gate_hpf_hz", GateField::HpfHz),
            ("gate.lpf_hz", "gate_lpf_hz", GateField::LpfHz),
            (
                "gate.hysteresis_db",
                "gate_hysteresis_db",
                GateField::HysteresisDb,
            ),
        ];
        for (dot, snake, field) in fields {
            assert_eq!(GateField::from_name(dot), Some(field));
            assert_eq!(GateField::from_name(snake), Some(field));
            let slot = encode_gate_field(field);
            assert_eq!(decode_gate_field(slot), Some(field));
        }
        assert_eq!(decode_gate_field(GATE_FIELD_SLOT_BASE + 99), None);
    }

    #[test]
    fn gate_field_store_updates_params() {
        let mut params = yeban_dsp::gate::NoiseGateParams::default();
        GateField::ThresholdDb.store(&mut params, -24.0);
        GateField::HpfHz.store(&mut params, 120.0);
        GateField::LpfHz.store(&mut params, 9000.0);
        GateField::HysteresisDb.store(&mut params, 3.0);
        GateField::Mode.store(&mut params, 2.0);
        assert!((params.threshold_db - (-24.0)).abs() < 1e-5);
        assert!((params.hpf_hz - 120.0).abs() < 1e-5);
        assert!((params.lpf_hz - 9000.0).abs() < 1e-5);
        assert!((params.hysteresis_db - 3.0).abs() < 1e-5);
        assert_eq!(params.mode, yeban_dsp::gate::GateMode::Ducker);
    }

    #[test]
    fn extended_effect_fields_encode_decode_roundtrip() {
        for f in REVERB_FIELDS {
            assert_eq!(decode_reverb_field(encode_reverb_field(f)), Some(f));
        }
        for f in CONV_FIELDS {
            assert_eq!(decode_conv_field(encode_conv_field(f)), Some(f));
        }
        for f in DELAY_DIRECT_FIELDS {
            let slot = encode_delay_field(f).expect("direct Delay field");
            assert_eq!(decode_delay_field(slot), Some(f));
        }
        for f in MOD_FIELDS {
            assert_eq!(decode_mod_field(encode_mod_field(f)), Some(f));
        }
        for f in TAPE_FIELDS {
            assert_eq!(decode_tape_field(encode_tape_field(f)), Some(f));
        }
        for f in CLIPPER_FIELDS {
            assert_eq!(decode_clipper_field(encode_clipper_field(f)), Some(f));
        }
        for f in EXCITER_FIELDS {
            assert_eq!(decode_exciter_field(encode_exciter_field(f)), Some(f));
        }
    }

    #[test]
    fn limiter_transient_crusher_noise_comb_field_roundtrip() {
        use yeban_dsp::device_param::{
            CombField, CrusherField, LimiterField, NoiseField, TransientField,
        };
        assert_eq!(encode_limiter_field(LimiterField::Lookahead), None);
        for &f in LimiterField::ALL {
            if f == LimiterField::Lookahead {
                continue;
            }
            let slot = encode_limiter_field(f).expect("direct limiter field");
            assert_eq!(decode_limiter_field(slot), Some(f));
        }
        assert_eq!(decode_limiter_field(LIMITER_FIELD_SLOT_BASE + 9), None);

        for &f in TransientField::ALL {
            assert_eq!(decode_transient_field(encode_transient_field(f)), Some(f));
        }
        assert_eq!(decode_transient_field(TRANSIENT_FIELD_SLOT_BASE + 9), None);

        for &f in CrusherField::ALL {
            assert_eq!(decode_crusher_field(encode_crusher_field(f)), Some(f));
        }
        assert_eq!(decode_crusher_field(CRUSHER_FIELD_SLOT_BASE + 9), None);

        for &f in NoiseField::ALL {
            assert_eq!(decode_noise_field(encode_noise_field(f)), Some(f));
        }
        assert_eq!(decode_noise_field(NOISE_FIELD_SLOT_BASE + 9), None);

        for &f in CombField::ALL {
            assert_eq!(decode_comb_field(encode_comb_field(f)), Some(f));
        }
        assert_eq!(decode_comb_field(COMB_FIELD_SLOT_BASE + 9), None);
    }

    #[test]
    fn studio_plugin_fields_encode_decode_roundtrip() {
        for &f in &AMP_CAB_FIELDS {
            assert_eq!(decode_amp_cab_field(encode_amp_cab_field(f)), Some(f));
        }
        for &f in &MULTIBAND_COMP_FIELDS {
            assert_eq!(
                decode_multiband_comp_field(encode_multiband_comp_field(f)),
                Some(f)
            );
        }
        for &f in &DEESSER_FIELDS {
            assert_eq!(decode_deesser_field(encode_deesser_field(f)), Some(f));
        }
        for &f in &VOCAL_RIDER_DIRECT_FIELDS {
            let slot = encode_vocal_rider_field(f).expect("direct VocalRider field");
            assert_eq!(decode_vocal_rider_field(slot), Some(f));
        }
        assert_eq!(
            encode_vocal_rider_field(yeban_dsp::device_param::VocalRiderField::LookaheadMs),
            None,
            "LookaheadMs changes PDC latency and must not be live-automated"
        );
        for &f in &VOCAL_SHIFTER_FIELDS {
            assert_eq!(
                decode_vocal_shifter_field(encode_vocal_shifter_field(f)),
                Some(f)
            );
        }
    }
}
