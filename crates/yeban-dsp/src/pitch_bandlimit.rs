//! 向上移调的带限（Nyquist 钳位）可测判据与起始淡入工具。
//!
//! 判据：用 4 阶 Butterworth 高通估计源 PCM 落在「移调后带限截止」之上的能量占比；
//! 该占比 ≥ [`BANDLIMIT_ATTENUATED_ENERGY_THRESHOLD`] 时，带限重采样/拉伸会把主要
//! 能量钳掉（近静音/明显衰减），用于 warnings 与是否需要抑制 onset click 的统一判定。
//! 分析按归一化采样率（fs = 2，Nyquist = 1）执行，与真实采样率无关，零分配。

/// 判定带限显著衰减/近静音的能量占比阈值（高通能量 / 总能量）。
pub const BANDLIMIT_ATTENUATED_ENERGY_THRESHOLD: f64 = 0.5;
/// clip 向上移调触发带限 onset 淡入的时长（秒）。
/// signalsmith-stretch 在带限近静音时起始约 40 ms 内有块边界瞬态，50 ms 线性淡入足以压住。
pub const CLIP_ONSET_FADE_SECONDS: f32 = 0.05;
/// SFZ 向上移调（抗混叠 sinc）起始淡入时长（秒）。
pub const SFZ_ONSET_FADE_SECONDS: f32 = 0.005;
/// SFZ 带限 sinc 截止占源 Nyquist 的比例上限（与 `sfz_instrument` 同一常量）。
pub const SFZ_UPWARD_CUTOFF: f32 = 0.88;

/// 由音分计算线性音高倍率。
#[must_use]
pub fn pitch_ratio_from_cents(cents: f32) -> f32 {
    libm::exp2f(cents / 1200.0)
}

/// 估计源 PCM 在 `cutoff_fraction`（相对源 Nyquist 的 0..=1）处 4 阶高通后的
/// 能量占比；返回 `0.0..=1.0`，全静音返回 `0.0`。
#[must_use]
pub fn attenuated_energy_fraction(pcm: &[f32], channels: usize, cutoff_fraction: f32) -> f64 {
    let channels = channels.max(1);
    if pcm.is_empty()
        || pcm.len() < channels
        || !cutoff_fraction.is_finite()
        || cutoff_fraction <= 0.0
        || cutoff_fraction >= 1.0
    {
        return 0.0;
    }
    let stages = highpass_stages(cutoff_fraction);
    let frames = pcm.len() / channels;
    let mut input_energy = 0.0_f64;
    let mut output_energy = 0.0_f64;
    for channel in 0..channels {
        let mut state = [[0.0_f64; 2]; 2];
        let mut index = channel;
        for _ in 0..frames {
            let x = pcm[index] as f64;
            index += channels;
            if !x.is_finite() {
                continue;
            }
            input_energy += x * x;
            let mut y = x;
            for (stage_index, (b0, b1, b2, a1, a2)) in stages.iter().enumerate() {
                let state0 = state[stage_index][0];
                let state1 = state[stage_index][1];
                let out = b0 * y + state0;
                state[stage_index][0] = b1 * y - a1 * out + state1;
                state[stage_index][1] = b2 * y - a2 * out;
                y = out;
            }
            if y.is_finite() {
                output_energy += y * y;
            }
        }
    }
    if input_energy <= 1e-24 {
        return 0.0;
    }
    (output_energy / input_energy).clamp(0.0, 1.0)
}

/// 4 阶 Butterworth 高通（两级二阶节；返回归一化系数 `(b0,b1,b2,a1,a2)`）。
fn highpass_stages(cutoff_fraction: f32) -> [(f64, f64, f64, f64, f64); 2] {
    const QS: [f64; 2] = [0.541_196_100_146_197, 1.306_562_964_876_064];
    let w0 = core::f64::consts::PI * f64::from(cutoff_fraction);
    let cos = libm::cos(w0);
    let sin = libm::sin(w0);
    QS.map(|q| {
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        (
            (1.0 + cos) * 0.5 / a0,
            -(1.0 + cos) / a0,
            (1.0 + cos) * 0.5 / a0,
            -2.0 * cos / a0,
            (1.0 - alpha) / a0,
        )
    })
}

/// 起始淡入增益：`frame_age` 从 0 起按线性斜坡到 1。
#[must_use]
pub fn onset_fade_gain(frame_age: u64, fade_frames: u32) -> f32 {
    if fade_frames == 0 || frame_age >= u64::from(fade_frames) {
        return 1.0;
    }
    frame_age as f32 / fade_frames as f32
}

/// 对交织 PCM 施加起始线性淡入（就地；`seconds <= 0` 或空缓冲为 no-op）。
pub fn apply_onset_fade_interleaved(
    samples: &mut [f32],
    channels: usize,
    sample_rate: u32,
    seconds: f32,
) {
    if samples.is_empty() || channels == 0 || !seconds.is_finite() || seconds <= 0.0 {
        return;
    }
    let frames = samples.len() / channels;
    let fade_frames = ((f64::from(seconds) * f64::from(sample_rate)).round() as u64)
        .clamp(1, u64::from(u32::MAX));
    if fade_frames == 0 || frames == 0 {
        return;
    }
    let fade_frames = u32::try_from(fade_frames).unwrap_or(u32::MAX);
    let ramp_frames = usize::try_from(fade_frames)
        .unwrap_or(usize::MAX)
        .min(frames);
    for frame in 0..ramp_frames {
        let gain = onset_fade_gain(frame as u64, fade_frames);
        let base = frame * channels;
        for channel in 0..channels {
            samples[base + channel] *= gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq_hz: f32, sample_rate: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (core::f32::consts::TAU * freq_hz * i as f32 / sample_rate).sin())
            .collect()
    }

    #[test]
    fn highpass_fraction_flags_bandlimited_upward_content_only() {
        let pcm_15k = sine(15_000.0, 48_000.0, 12_000);
        let high = attenuated_energy_fraction(&pcm_15k, 1, 0.5);
        assert!(high >= BANDLIMIT_ATTENUATED_ENERGY_THRESHOLD, "high={high}");
        let pcm_1k = sine(1_000.0, 48_000.0, 12_000);
        let low = attenuated_energy_fraction(&pcm_1k, 1, 0.5);
        assert!(low < 0.01, "low={low}");
        let pcm_10k = sine(10_000.0, 48_000.0, 12_000);
        let audible = attenuated_energy_fraction(&pcm_10k, 1, 0.5);
        assert!(
            audible < BANDLIMIT_ATTENUATED_ENERGY_THRESHOLD,
            "audible={audible}"
        );
        assert_eq!(attenuated_energy_fraction(&[0.0; 512], 2, 0.5), 0.0);
    }

    #[test]
    fn onset_fade_is_linear_and_reaches_unity() {
        assert_eq!(onset_fade_gain(0, 4), 0.0);
        assert!((onset_fade_gain(2, 4) - 0.5).abs() < 1e-6);
        assert_eq!(onset_fade_gain(4, 4), 1.0);
        let mut pcm = vec![1.0_f32; 16];
        apply_onset_fade_interleaved(&mut pcm, 2, 48_000, 0.000_01);
        assert!(pcm[0] < pcm[2]);
        assert!(pcm[0] < 0.5);
    }
}
