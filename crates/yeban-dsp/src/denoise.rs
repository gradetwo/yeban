//! STFT spectral noise reduction (Wiener / over-subtraction with auto noise floor).
//!
//! Pure Rust classical DSP using `realfft` and `libm` (`ARCH-DET-001`), zero ML weights.

use realfft::RealFftPlanner;
use realfft::num_complex::Complex;

/// Parameters for mono STFT spectral denoising.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpectralDenoiseConfig {
    /// Suppression strength in `0.0..=1.0` (0 = bypass).
    pub strength: f32,
    /// Minimum spectral gain floor in `0.01..=1.0` to curb musical noise.
    pub floor_gain: f32,
    /// Fraction of quietest frames used to estimate the stationary noise floor.
    pub noise_frames_pct: f32,
    /// FFT size (clamped to power of 2 in `256..=4096`).
    pub fft_size: usize,
}

impl Default for SpectralDenoiseConfig {
    fn default() -> Self {
        Self {
            strength: 0.75,
            floor_gain: 0.08,
            noise_frames_pct: 0.15,
            fft_size: 1024,
        }
    }
}

fn clamp_fft_size(n: usize) -> usize {
    let clamped = n.clamp(256, 4096);
    clamped.next_power_of_two().clamp(256, 4096)
}

fn hann_window(n: usize) -> Vec<f32> {
    let denom = n.max(1) as f32;
    (0..n)
        .map(|i| 0.5 * (1.0 - libm::cosf(2.0 * core::f32::consts::PI * (i as f32) / denom)))
        .collect()
}

/// Apply two-pass STFT Wiener / over-subtraction noise reduction to a mono signal.
#[must_use]
pub fn spectral_denoise_mono(
    input: &[f32],
    _sample_rate: u32,
    cfg: &SpectralDenoiseConfig,
) -> Vec<f32> {
    let strength = if cfg.strength.is_finite() {
        cfg.strength.clamp(0.0, 1.0)
    } else {
        SpectralDenoiseConfig::default().strength
    };
    if input.is_empty() || strength <= 0.0 {
        return input.to_vec();
    }
    let floor_gain = if cfg.floor_gain.is_finite() {
        cfg.floor_gain.clamp(0.01, 1.0)
    } else {
        SpectralDenoiseConfig::default().floor_gain
    };
    let noise_pct = if cfg.noise_frames_pct.is_finite() {
        cfg.noise_frames_pct.clamp(0.01, 0.9)
    } else {
        SpectralDenoiseConfig::default().noise_frames_pct
    };

    let n = clamp_fft_size(cfg.fft_size);
    let hop = n / 2;
    let bins = n / 2 + 1;
    let window = hann_window(n);

    // Pad with `n` zeros on left and enough on right so every input sample has full COLA coverage.
    let pad_left = hop;
    let total_min = pad_left + input.len() + n;
    let num_frames = ((total_min - n) / hop) + 1;
    let padded_len = (num_frames - 1) * hop + n;
    let mut padded = vec![0.0f32; padded_len];
    for (dst, &s) in padded[pad_left..pad_left + input.len()]
        .iter_mut()
        .zip(input)
    {
        *dst = if s.is_finite() { s } else { 0.0 };
    }

    let mut planner = RealFftPlanner::<f32>::new();
    let r2c = planner.plan_fft_forward(n);
    let c2r = planner.plan_fft_inverse(n);
    let mut scratch_fwd = r2c.make_scratch_vec();
    let mut scratch_inv = c2r.make_scratch_vec();
    let mut time_buf = vec![0.0f32; n];
    let mut spec_buf = vec![Complex::new(0.0f32, 0.0f32); bins];

    // Pass 1: STFT analysis and frame power ranking for noise floor estimation.
    let mut spectra: Vec<Vec<Complex<f32>>> = Vec::with_capacity(num_frames);
    let mut frame_powers: Vec<(f32, usize)> = Vec::with_capacity(num_frames);
    for f in 0..num_frames {
        let off = f * hop;
        for i in 0..n {
            time_buf[i] = padded[off + i] * window[i];
        }
        r2c.process_with_scratch(&mut time_buf, &mut spec_buf, &mut scratch_fwd)
            .expect("realfft forward buffer lengths match plan");
        let power_sum: f32 = spec_buf.iter().map(|c| c.norm_sqr()).sum();
        frame_powers.push((power_sum, f));
        spectra.push(spec_buf.clone());
    }

    frame_powers.sort_by(|a, b| a.0.total_cmp(&b.0));
    let n_noise = ((num_frames as f32) * noise_pct)
        .round()
        .clamp(1.0, num_frames as f32) as usize;
    let mut noise_psd = vec![0.0f32; bins];
    for &(_, idx) in &frame_powers[..n_noise] {
        for (dst, c) in noise_psd.iter_mut().zip(&spectra[idx]) {
            *dst += c.norm_sqr();
        }
    }
    let inv_n_noise = 1.0 / (n_noise as f32);
    for p in &mut noise_psd {
        *p *= inv_n_noise;
    }

    // Pass 2: Wiener / over-subtraction gain with temporal smoothing and COLA overlap-add.
    let mut prev_gain = vec![1.0f32; bins];
    let mut out_padded = vec![0.0f32; padded_len];
    let mut weight_sum = vec![0.0f32; padded_len];
    let inv_n = 1.0 / (n as f32);
    let over_sub = strength * 1.5;

    for (f, mut spec) in spectra.into_iter().enumerate() {
        let off = f * hop;
        for k in 0..bins {
            let p_k = spec[k].norm_sqr().max(1e-12);
            let raw_gain = (1.0 - over_sub * noise_psd[k] / p_k).clamp(floor_gain, 1.0);
            let gain = if f == 0 {
                raw_gain
            } else {
                prev_gain[k] * 0.35 + raw_gain * 0.65
            };
            prev_gain[k] = gain;
            spec[k] *= gain;
        }
        // realfft requires DC and Nyquist imaginary parts to be zero.
        spec[0].im = 0.0;
        if let Some(nyq) = spec.last_mut() {
            nyq.im = 0.0;
        }
        c2r.process_with_scratch(&mut spec, &mut time_buf, &mut scratch_inv)
            .expect("realfft inverse buffer lengths match plan");
        for i in 0..n {
            let w = window[i];
            out_padded[off + i] += time_buf[i] * inv_n * w;
            weight_sum[off + i] += w * w;
        }
    }

    let mut out = Vec::with_capacity(input.len());
    for i in 0..input.len() {
        let idx = pad_left + i;
        let w = weight_sum[idx];
        let sample = if w > 1e-6 { out_padded[idx] / w } else { 0.0 };
        out.push(if sample.is_finite() { sample } else { 0.0 });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(xs: &[f32]) -> f32 {
        if xs.is_empty() {
            return 0.0;
        }
        let sum: f64 = xs.iter().map(|&x| (x as f64) * (x as f64)).sum();
        libm::sqrtf((sum / xs.len() as f64) as f32)
    }

    #[test]
    fn silence_stays_zero() {
        let zeros = vec![0.0f32; 4096];
        let out = spectral_denoise_mono(&zeros, 48_000, &SpectralDenoiseConfig::default());
        assert_eq!(out.len(), zeros.len());
        assert!(out.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn sine_plus_noise_improves_snr_by_at_least_6db() {
        let sr = 48_000u32;
        let len = 48_000usize;
        let mut clean = vec![0.0f32; len];
        let mut noise = vec![0.0f32; len];
        let mut state: u64 = 0x1234_5678_9abc_def0;
        for i in 0..len {
            // Active sine in the second half so first half provides quiet noise frames.
            if i >= len / 3 && i < 2 * len / 3 {
                clean[i] =
                    0.4 * libm::sinf(2.0 * core::f32::consts::PI * 1000.0 * (i as f32) / sr as f32);
            }
            // Deterministic SplitMix64 noise in [-0.04, 0.04].
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^= z >> 31;
            let u = ((z >> 40) as f32) / ((1u32 << 24) as f32);
            noise[i] = (u * 2.0 - 1.0) * 0.04;
        }
        let noisy: Vec<f32> = clean.iter().zip(&noise).map(|(c, n)| c + n).collect();
        let out = spectral_denoise_mono(&noisy, sr, &SpectralDenoiseConfig::default());
        assert_eq!(out.len(), noisy.len());
        assert!(out.iter().all(|s| s.is_finite()));

        // Measure noise floor reduction in the quiet first quarter.
        let in_noise = rms(&noisy[..len / 4]);
        let out_noise = rms(&out[..len / 4]);
        let reduction_db = 20.0 * libm::log10f((in_noise / out_noise.max(1e-9)).max(1e-9));
        assert!(
            reduction_db >= 6.0,
            "expected >= 6 dB noise floor reduction, got {reduction_db:.2} dB"
        );
        // Signal tone must remain largely intact in the middle region.
        let in_sig = rms(&noisy[len / 2..len / 2 + 4800]);
        let out_sig = rms(&out[len / 2..len / 2 + 4800]);
        assert!(
            out_sig > in_sig * 0.7,
            "signal attenuated too much: in={in_sig}, out={out_sig}"
        );
    }
}
