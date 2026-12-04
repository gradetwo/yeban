//! 音频片段的**弹性拉伸 ＋ 音高移动**：离线/控制线程一次性渲染（离线限定）。
//!
//! ## 它补的是哪一格
//!
//! 实时引擎的音频片段路径此前只有「按帧直读」：`stretch_ratio` 与
//! `pitch_shift_cents` 在模型里有一等字段，却没有一条算法把它们变成 PCM。
//! 本模块用仓库已裁决的唯一弹性算法 [`signalsmith_stretch::Stretch`]
//! （MIT，[ARCH-DSP-004]）把**整段素材**渲染成新的交织 PCM：
//!
//! * `stretch_ratio` = **输出秒 / 输入秒**（`2.0` = 拉长一倍，`0.5` = 压缩一半）；
//!   输出帧数 = `round(输入帧数 × 拉伸比)`；
//! * `pitch_shift_cents` = 音分（`+1200` = 升高一个八度）；**不改输出帧数**；
//! * 两者同时给时由同一个实例一次完成（先/后分两次渲染会引入两次相位重构）。
//!
//! ## 为什么必须在控制线程/离线线程
//!
//! `signalsmith-stretch` 的 `exact` 是块处理，内部有 FFT 与堆分配；它**绝不**
//! 能进实时回调。调用方（引擎快照注入、离线导出、MCP 渲染）都在控制线程
//! 调用本函数，把结果存进 `Arc<[f32]>` 后再交给实时侧直读 —— 实时侧仍然
//! 零分配、零锁、零 I/O（[ARCH-RT-001] / [MUST-GATE-001]）。
//!
//! ## 确定性
//!
//! 拉伸实例用固定种子 [`TRANSFORM_SEED`] 构造（vendored 版本的
//! `preset_default_seeded`），且本模块不读时钟/环境变量、不引入随机源；
//! 同一输入、同一参数、同一构建与调用序列 ⇒ 输出逐位相同。恒等参数走
//! **拷贝快路径**，不经过拉伸器 ⇒ 与加本模块之前逐位相同。
//!
//! ## 与离线/实时一致的边界
//!
//! 两条路径都只调用 [`render_transformed_pcm`] **一次**（同一份代码、同一
//! 组常量），之后只做「从第 N 帧直读」；因此不存在两份 DSP 各自演化导致
//! 的离线/实时漂移。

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
///
/// `channels` 只接受 1 / 2；`sample_rate` 必须非零。返回的交织样本与输入
/// 同声道、同采样率，帧数 = `round(输入帧数 × stretch_ratio)`（非空输入至少
/// 一帧）。两项都是恒等值时直接 `to_vec()`（逐位不变）。
///
/// # Errors
///
/// 形状/值域非法 ⇒ 对应 [`AudioClipTransformError`]；拉伸器拒绝整段渲染 ⇒
/// [`AudioClipTransformError::RenderFailed`]。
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
    // `exact` 要求输出至少 `2 × output_latency`；短片段（尤其纯移调）会被它
    // 直接拒绝（返回 false）。多渲染到门槛再截回请求帧数：多出的尾部是
    // latency 补偿后的空尾，不进入结果。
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

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RATE: u32 = 48_000;
    const FRAMES: usize = 4800;

    fn sine(frequency: f32) -> Vec<f32> {
        (0..FRAMES)
            .map(|index| {
                let seconds = index as f32 / SAMPLE_RATE as f32;
                (2.0 * std::f32::consts::PI * frequency * seconds).sin() * 0.5
            })
            .collect()
    }

    /// 用上行过零次数估基频：对稳态正弦足够，且不依赖 FFT。
    fn estimate_frequency(samples: &[f32]) -> f32 {
        let mut crossings = 0usize;
        let mut previous = samples[0];
        for &sample in &samples[1..] {
            if previous < 0.0 && sample >= 0.0 {
                crossings += 1;
            }
            previous = sample;
        }
        crossings as f32 * SAMPLE_RATE as f32 / samples.len() as f32
    }

    #[test]
    fn identity_is_bit_identical_copy() {
        let input = sine(440.0);
        let output = render_transformed_pcm(&input, 1, SAMPLE_RATE, 1.0, 0.0).expect("identity");
        assert_eq!(input.len(), output.len());
        assert!(
            input
                .iter()
                .zip(&output)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }

    #[test]
    fn stretch_changes_duration_and_keeps_pitch() {
        let input = sine(440.0);
        let output = render_transformed_pcm(&input, 1, SAMPLE_RATE, 2.0, 0.0).expect("stretch");
        assert_eq!(output.len(), input.len() * 2, "2× 拉伸必须把帧数翻倍");
        let before = estimate_frequency(&input);
        let after = estimate_frequency(&output);
        assert!(
            (before - after).abs() < 8.0,
            "拉伸不得移动基频：{before} Hz -> {after} Hz"
        );
    }

    #[test]
    fn pitch_shift_moves_fundamental_and_keeps_duration() {
        let input = sine(440.0);
        let output = render_transformed_pcm(&input, 1, SAMPLE_RATE, 1.0, 1200.0).expect("pitch");
        assert_eq!(output.len(), input.len(), "移调不得改帧数");
        let _before = estimate_frequency(&input);
        let after = estimate_frequency(&output);
        assert!(
            (after - 880.0).abs() < 12.0,
            "+1200 音分必须把 440 Hz 移到约 880 Hz：输入 {_before} Hz -> 输出 {after} Hz"
        );
    }

    #[test]
    fn same_transform_twice_is_bit_identical() {
        let input = sine(440.0);
        let a = render_transformed_pcm(&input, 1, SAMPLE_RATE, 1.5, 300.0).expect("first");
        let b = render_transformed_pcm(&input, 1, SAMPLE_RATE, 1.5, 300.0).expect("second");
        assert_eq!(a.len(), b.len());
        assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
    }

    #[test]
    fn stereo_shape_is_preserved() {
        let mono = sine(440.0);
        let mut stereo = Vec::with_capacity(mono.len() * 2);
        for &sample in &mono {
            stereo.push(sample);
            stereo.push(-sample);
        }
        let output = render_transformed_pcm(&stereo, 2, SAMPLE_RATE, 1.5, 0.0).expect("stereo");
        assert_eq!(output.len(), stereo.len() * 3 / 2);
    }
}
