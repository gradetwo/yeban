//! 音频片段的**弹性拉伸 ＋ 音高移动**：离线/控制线程一次性渲染（离线限定）。

use signalsmith_stretch::Stretch;

use crate::pitch_bandlimit::{
    BANDLIMIT_ATTENUATED_ENERGY_THRESHOLD, CLIP_ONSET_FADE_SECONDS, apply_onset_fade_interleaved,
    attenuated_energy_fraction, pitch_ratio_from_cents,
};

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
///
/// 兼容旧签名（不反转）；需要反转时用 [`render_transformed_pcm_ex`]。
pub fn render_transformed_pcm(
    input: &[f32],
    channels: u16,
    sample_rate: u32,
    stretch_ratio: f32,
    pitch_shift_cents: f32,
) -> Result<Vec<f32>, AudioClipTransformError> {
    render_transformed_pcm_ex(
        input,
        channels,
        sample_rate,
        stretch_ratio,
        pitch_shift_cents,
        false,
    )
}

/// 完整变换：拉伸 / 变调 / 反转。
///
/// `reverse = true` 时先按帧倒放整段输入（保留每帧内左右声道对应），
/// 再做拉伸与变调。倒放在最前面，因此与弹性参数可任意叠加、顺序确定。
pub fn render_transformed_pcm_ex(
    input: &[f32],
    channels: u16,
    sample_rate: u32,
    stretch_ratio: f32,
    pitch_shift_cents: f32,
    reverse: bool,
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

    // 反转：按帧倒放整段输入（每帧内左右声道保持配对）。放在拉伸/变调之前，
    // 使倒放与弹性参数顺序确定、可叠加。
    let reversed: Vec<f32>;
    let source: &[f32] = if reverse {
        reversed = input
            .chunks_exact(channel_count)
            .rev()
            .flat_map(|frame| frame.iter().copied())
            .collect();
        &reversed
    } else {
        input
    };

    if stretch_ratio == 1.0 && pitch_shift_cents == 0.0 {
        // 纯反转：无需经过拉伸器，直接返回倒放缓冲。
        return Ok(source.to_vec());
    }
    let pitch_ratio = pitch_ratio_from_cents(pitch_shift_cents);
    let bandlimited_upward = pitch_shift_cents > 0.0
        && pitch_ratio > 1.02
        && attenuated_energy_fraction(source, channel_count, 1.0 / pitch_ratio)
            >= BANDLIMIT_ATTENUATED_ENERGY_THRESHOLD;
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
    if !stretch.exact(source, &mut output) {
        return Err(AudioClipTransformError::RenderFailed);
    }
    output.truncate(
        target_frames
            .checked_mul(channel_count)
            .ok_or(AudioClipTransformError::OutputTooLong)?,
    );
    if bandlimited_upward {
        apply_onset_fade_interleaved(
            &mut output,
            channel_count,
            sample_rate,
            CLIP_ONSET_FADE_SECONDS,
        );
    }
    let input_peak =
        source.iter().fold(
            0.0_f32,
            |acc, &v| if v.is_finite() { acc.max(v.abs()) } else { acc },
        );
    limit_overshoot_interleaved(
        &mut output,
        channel_count,
        sample_rate,
        input_peak.max(0.988_553_1),
    );
    Ok(output)
}

/// 离线声道联动前瞻峰值安全上限（−0.1 dBFS）：仅在拉伸/变调引起峰值超限时平滑压限，
/// 未超限时逐位直通，保持立体声像与瞬态清晰度。
fn limit_overshoot_interleaved(
    samples: &mut [f32],
    channels: usize,
    sample_rate: u32,
    ceiling: f32,
) {
    if samples.is_empty() || channels == 0 || ceiling <= 0.0 {
        return;
    }
    let mut peak = 0.0_f32;
    for &s in samples.iter() {
        if s.is_finite() {
            peak = peak.max(s.abs());
        }
    }
    if peak <= ceiling {
        return;
    }
    let sr = (sample_rate as f32).max(1.0);
    let attack_frames = (0.0015 * sr).max(1.0);
    let attack_step = 1.0 / attack_frames;
    let release_coeff = 1.0 - libm::expf(-1.0 / (0.050 * sr).max(1.0));
    let num_frames = samples.len() / channels;
    let mut gain = vec![1.0_f32; num_frames];
    for (f, g) in gain.iter_mut().enumerate() {
        let base = f * channels;
        let mut frame_peak = 0.0_f32;
        for c in 0..channels {
            let s = samples[base + c];
            if s.is_finite() {
                frame_peak = frame_peak.max(s.abs());
            }
        }
        if frame_peak > ceiling {
            *g = ceiling / frame_peak;
        }
    }
    for i in (0..num_frames.saturating_sub(1)).rev() {
        let ramped = (gain[i + 1] + attack_step).min(1.0);
        if ramped < gain[i] {
            gain[i] = ramped;
        }
    }
    for i in 1..num_frames {
        let released = gain[i - 1] + (1.0 - gain[i - 1]) * release_coeff;
        if released < gain[i] {
            gain[i] = released;
        }
    }
    for (f, &g) in gain.iter().enumerate() {
        let base = f * channels;
        for c in 0..channels {
            if samples[base + c].is_finite() {
                samples[base + c] *= g;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverse_stereo_is_exact() {
        // 3 帧立体声：每帧 (L,R) 成对倒放。
        let input = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        let out = render_transformed_pcm_ex(&input, 2, 44_100, 1.0, 0.0, true).unwrap();
        assert_eq!(out, vec![5.0, 6.0, 3.0, 4.0, 1.0, 2.0]);
    }

    #[test]
    fn reverse_mono_is_exact() {
        let input = [1.0, 2.0, 3.0, 4.0];
        let out = render_transformed_pcm_ex(&input, 1, 44_100, 1.0, 0.0, true).unwrap();
        assert_eq!(out, vec![4.0, 3.0, 2.0, 1.0]);
    }

    #[test]
    fn no_reverse_is_identity() {
        let input = [1.0, 2.0, 3.0, 4.0];
        let out = render_transformed_pcm_ex(&input, 1, 44_100, 1.0, 0.0, false).unwrap();
        assert_eq!(out, input);
    }

    #[test]
    fn reverse_with_stretch_keeps_length_and_differs() {
        // 反转 + 拉伸 2.0：输出帧数 = 输入帧数 × 2，且倒放与不倒放结果不同。
        // 用较长输入越过 stretcher 的内部延迟，确保输出含真实音频。
        let input: Vec<f32> = (0..4096).map(|i| (i as f32 * 0.017).sin() * 0.5).collect();
        let rev = render_transformed_pcm_ex(&input, 1, 44_100, 2.0, 0.0, true).unwrap();
        let fwd = render_transformed_pcm_ex(&input, 1, 44_100, 2.0, 0.0, false).unwrap();
        assert_eq!(rev.len(), input.len() * 2);
        assert_eq!(rev.len(), fwd.len());
        assert!(rev.iter().any(|s| s.abs() > 1e-4));
        // 倒放与正向拉伸结果应有明显差异。
        let diff: f64 = rev
            .iter()
            .zip(fwd.iter())
            .map(|(a, b)| (a - b) as f64 * (a - b) as f64)
            .sum();
        assert!(diff > 1e-3, "reverse+stretch should differ from stretch");
    }

    #[test]
    fn stretched_hot_signal_is_peak_safe() {
        // 接近满刻度（−0.2 dBFS）的复合谐波经弹性拉伸后相移色散易产生超 0 dBFS 峰值，
        // 离线前瞻上限应将其平滑压至 −0.1 dBFS 以内。
        let n = 48_000;
        let mut input = Vec::with_capacity(n * 2);
        for i in 0..n {
            let t = i as f32 / 48_000.0;
            let s = (0.55 * (std::f32::consts::TAU * 180.0 * t).sin()
                + 0.35 * (std::f32::consts::TAU * 540.0 * t).sin()
                + 0.25 * (std::f32::consts::TAU * 1260.0 * t).sin())
            .clamp(-0.97, 0.97);
            input.push(s);
            input.push(s * 0.95);
        }
        let out = render_transformed_pcm(&input, 2, 48_000, 0.78, 0.0).unwrap();
        let peak = out.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        assert!(
            peak <= 0.99,
            "stretched output must not exceed -0.1 dBFS, got {peak}"
        );
    }
}
