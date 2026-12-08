//! 音频片段的**弹性拉伸 ＋ 音高移动**：离线/控制线程一次性渲染（离线限定）。

use signalsmith_stretch::Stretch;

/// 拉伸比的合法下界（含）：与 [`yeban_model::music::AUDIO_CLIP_STRETCH_MIN`] 同值。
pub const STRETCH_MIN: f32 = 0.25;
/// 拉伸比的合法上界（含）：与 [`yeban_model::music::AUDIO_CLIP_STRETCH_MAX`] 同值。
pub const STRETCH_MAX: f32 = 4.0;
/// 音高移动的合法绝对值上界（含，音分）：与模型同值。
pub const PITCH_MAX_ABS_CENTS: f32 = 1200.0;
/// 固定的拉伸器 RNG 种子（只求逐轮相同；值本身任意，见 vendored 说明）。
pub const TRANSFORM_SEED: i64 = 0;

/// 弹性渲染失败的原因（调用方如实上报，不静默降级）。
#[derive(Debug, Clone, PartialEq)]
pub enum AudioClipTransformError {
    /// 声道数不是 1 / 2（引擎只接受这两种）。
    UnsupportedChannels {
        /// 实际收到的声道数。
        channels: u16,
    },
    /// 交织样本数不是声道数的整数倍。
    RaggedInterleaved {
        /// 交织样本数。
        samples: usize,
        /// 声道数。
        channels: u16,
    },
    /// 采样率不可用（0）。
    InvalidSampleRate,
    /// 拉伸比非有限或越界。
    StretchOutOfRange {
        /// 实际收到的拉伸比。
        value: f32,
    },
    /// 音高移动非有限或越界。
    PitchOutOfRange {
        /// 实际收到的音高移动（音分）。
        value: f32,
    },
    /// 输出帧数放不进 `usize`。
    OutputTooLong,
    /// `signalsmith-stretch` 报告无法按请求长度完成整段渲染。
    RenderFailed,
}

impl core::fmt::Display for AudioClipTransformError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnsupportedChannels { channels } => {
                write!(
                    formatter,
                    "audio clip channels {channels} unsupported (only 1/2)"
                )
            }
            Self::RaggedInterleaved { samples, channels } => write!(
                formatter,
                "audio clip has {samples} interleaved samples, not a multiple of {channels}"
            ),
            Self::InvalidSampleRate => write!(formatter, "audio clip sample rate is zero"),
            Self::StretchOutOfRange { value } => write!(
                formatter,
                "audio clip stretch ratio {value} out of range {STRETCH_MIN}..={STRETCH_MAX}"
            ),
            Self::PitchOutOfRange { value } => write!(
                formatter,
                "audio clip pitch shift {value} cents out of range -{PITCH_MAX_ABS_CENTS}..={PITCH_MAX_ABS_CENTS}"
            ),
            Self::OutputTooLong => {
                write!(formatter, "audio clip transformed length overflows usize")
            }
            Self::RenderFailed => write!(
                formatter,
                "signalsmith-stretch could not render exact length"
            ),
        }
    }
}

impl std::error::Error for AudioClipTransformError {}

/// 把一段交织 PCM 按 `stretch_ratio` / `pitch_shift_cents` 渲染成新 PCM。
pub fn render_transformed_pcm(
    input: &[f32],
    channels: u16,
    sample_rate: u32,
    stretch_ratio: f32,
    pitch_shift_cents: f32,
) -> Result<Vec<f32>, AudioClipTransformError> {
    if !matches!(channels, 1 | 2) {
        return Err(AudioClipTransformError::UnsupportedChannels { channels });
    }
    if !input.len().is_multiple_of(usize::from(channels)) {
        return Err(AudioClipTransformError::RaggedInterleaved {
            samples: input.len(),
            channels,
        });
    }
    if sample_rate == 0 {
        return Err(AudioClipTransformError::InvalidSampleRate);
    }
    if !stretch_ratio.is_finite() || !(STRETCH_MIN..=STRETCH_MAX).contains(&stretch_ratio) {
        return Err(AudioClipTransformError::StretchOutOfRange {
            value: stretch_ratio,
        });
    }
    if !pitch_shift_cents.is_finite() || pitch_shift_cents.abs() > PITCH_MAX_ABS_CENTS {
        return Err(AudioClipTransformError::PitchOutOfRange {
            value: pitch_shift_cents,
        });
    }
    let channel_count = usize::from(channels);
    let input_frames = input.len() / channel_count;
    if input_frames == 0 {
        return Ok(Vec::new());
    }
    if stretch_ratio == 1.0 && pitch_shift_cents == 0.0 {
        return Ok(input.to_vec());
    }
    let target_frames = (input_frames as f64 * f64::from(stretch_ratio)).round();
    if !target_frames.is_finite() || target_frames <= 0.0 || target_frames > usize::MAX as f64 {
        return Err(AudioClipTransformError::OutputTooLong);
    }
    let target_frames = (target_frames as usize).max(1);
    let mut stretch =
        Stretch::preset_default_seeded(u32::from(channels), sample_rate, TRANSFORM_SEED);
    stretch.set_transpose_factor_semitones(pitch_shift_cents / 100.0, None);
    let render_frames = target_frames.max(stretch.output_latency().saturating_mul(2));
    let render_len = render_frames
        .checked_mul(channel_count)
        .ok_or(AudioClipTransformError::OutputTooLong)?;
    let mut output = vec![0.0_f32; render_len];
    if !stretch.exact(input, &mut output) {
        return Err(AudioClipTransformError::RenderFailed);
    }
    output.truncate(
        target_frames
            .checked_mul(channel_count)
            .ok_or(AudioClipTransformError::OutputTooLong)?,
    );
    Ok(output)
}
