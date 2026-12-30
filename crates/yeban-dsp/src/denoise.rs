//! STFT spectral noise reduction (Wiener / over-subtraction with auto noise floor).
//!
//! Pure Rust classical DSP using `realfft` and `libm` (`ARCH-DET-001`), zero ML weights.

use rayon::prelude::*;
use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::{Arc, OnceLock};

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

struct DenoiseFftCache {
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
}

fn cached_denoise_fft(n: usize) -> &'static DenoiseFftCache {
    static C256: OnceLock<DenoiseFftCache> = OnceLock::new();
    static C512: OnceLock<DenoiseFftCache> = OnceLock::new();
    static C1024: OnceLock<DenoiseFftCache> = OnceLock::new();
    static C2048: OnceLock<DenoiseFftCache> = OnceLock::new();
    static C4096: OnceLock<DenoiseFftCache> = OnceLock::new();
    let slot = match n {
        256 => &C256,
        512 => &C512,
        1024 => &C1024,
        2048 => &C2048,
        _ => &C4096,
    };
    slot.get_or_init(|| {
        let mut planner = RealFftPlanner::<f32>::new();
        let r2c = planner.plan_fft_forward(n);
        let c2r = planner.plan_fft_inverse(n);
        DenoiseFftCache {
            r2c,
            c2r,
            window: hann_window(n),
        }
    })
}

/// Noise profile diagnostics returned alongside denoised audio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DenoiseStats {
    /// Confidence (0..=1) that the estimated floor is stationary noise rather than speech.
    pub noise_confidence: f32,
    /// Estimated noise-floor RMS in dBFS.
    pub noise_floor_dbfs: f32,
}

/// Apply two-pass STFT Wiener / over-subtraction noise reduction to a mono signal.
#[must_use]
pub fn spectral_denoise_mono(
    input: &[f32],
    sample_rate: u32,
    cfg: &SpectralDenoiseConfig,
) -> Vec<f32> {
    spectral_denoise_mono_with_stats(input, sample_rate, cfg).0
}

/// Same as [`spectral_denoise_mono`] but also reports noise-profile confidence.
#[must_use]
pub fn spectral_denoise_mono_with_stats(
    input: &[f32],
    _sample_rate: u32,
    cfg: &SpectralDenoiseConfig,
) -> (Vec<f32>, DenoiseStats) {
    let strength = if cfg.strength.is_finite() {
        cfg.strength.clamp(0.0, 1.0)
    } else {
        SpectralDenoiseConfig::default().strength
    };
    if input.is_empty() || strength <= 0.0 {
        return (
            input.to_vec(),
            DenoiseStats {
                noise_confidence: 0.0,
                noise_floor_dbfs: -120.0,
            },
        );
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
    // 75% overlap (hop = n / 4) makes Hann^2 exact COLA (sum == 1.5),
    // eliminating 50%-overlap frame-rate modulation ripple.
    let hop = n / 4;
    let bins = n / 2 + 1;
    let cache = cached_denoise_fft(n);
    let window = &cache.window;
    let r2c = &cache.r2c;
    let c2r = &cache.c2r;

    // 3 * hop left padding ensures full 4-frame COLA coverage from sample 0.
    let pad_left = n - hop;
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

    // Pass 1: Parallel STFT analysis over flat spectra buffer.
    let mut spectra = vec![Complex::new(0.0f32, 0.0f32); num_frames * bins];
    let mut frame_powers: Vec<(f32, usize)> = vec![(0.0, 0); num_frames];
    let analyze_chunk =
        |f_start: usize, spec_chunk: &mut [Complex<f32>], pwr_chunk: &mut [(f32, usize)]| {
            let mut scratch_fwd = r2c.make_scratch_vec();
            let mut time_buf = vec![0.0f32; n];
            for (local, (spec, pwr_slot)) in spec_chunk
                .chunks_exact_mut(bins)
                .zip(pwr_chunk.iter_mut())
                .enumerate()
            {
                let f = f_start + local;
                let off = f * hop;
                for i in 0..n {
                    time_buf[i] = padded[off + i] * window[i];
                }
                r2c.process_with_scratch(&mut time_buf, spec, &mut scratch_fwd)
                    .expect("realfft forward buffer lengths match plan");
                let power_sum: f32 = spec.iter().map(|c| c.norm_sqr()).sum();
                *pwr_slot = (power_sum, f);
            }
        };
    if num_frames < 32 {
        analyze_chunk(0, &mut spectra, &mut frame_powers);
    } else {
        let chunk_frames = 32usize;
        spectra
            .par_chunks_mut(chunk_frames * bins)
            .zip(frame_powers.par_chunks_mut(chunk_frames))
            .enumerate()
            .for_each(|(c_idx, (sc, pc))| analyze_chunk(c_idx * chunk_frames, sc, pc));
    }

    // Exclude zero-padded boundary frames from noise-floor estimation so short clips
    // do not underestimate the stationary noise PSD.
    let input_end = pad_left + input.len();
    let mut interior_powers: Vec<(f32, usize)> = frame_powers
        .iter()
        .copied()
        .filter(|&(_, f)| {
            let off = f * hop;
            off >= pad_left && off + n <= input_end
        })
        .collect();
    let candidates = if interior_powers.is_empty() {
        &mut frame_powers
    } else {
        &mut interior_powers
    };
    let n_noise = ((candidates.len() as f32) * noise_pct)
        .round()
        .clamp(1.0, candidates.len() as f32) as usize;
    if n_noise < candidates.len() {
        candidates.select_nth_unstable_by(n_noise, |a, b| {
            a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1))
        });
    }
    let mut noise_indices: Vec<usize> = candidates[..n_noise].iter().map(|&(_, idx)| idx).collect();
    noise_indices.sort_unstable();
    let mut noise_psd = vec![0.0f32; bins];
    for idx in noise_indices {
        let spec = &spectra[idx * bins..(idx + 1) * bins];
        for (dst, c) in noise_psd.iter_mut().zip(spec) {
            *dst += c.norm_sqr();
        }
    }
    let inv_n_noise = 1.0 / (n_noise as f32);
    for p in &mut noise_psd {
        *p *= inv_n_noise;
    }
    let noise_power: f32 = noise_psd.iter().sum();
    let mean_interior_power: f32 = if candidates.is_empty() {
        0.0
    } else {
        candidates.iter().map(|&(p, _)| p).sum::<f32>() / (candidates.len() as f32)
    };
    // Stationary noise floor should sit well below average speech energy. When the
    // quietest frames are almost as loud as the average (continuous speech), the
    // "noise profile" is actually speech: confidence approaches zero.
    let floor_db = 10.0 * libm::log10f(noise_power.max(1e-20) / (n as f32));
    let mean_db = 10.0 * libm::log10f(mean_interior_power.max(1e-20) / (n as f32));
    let separation_db = (mean_db - floor_db).max(0.0);
    let noise_confidence = ((separation_db - 3.0) / 17.0).clamp(0.0, 1.0);
    let noise_floor_dbfs =
        10.0 * libm::log10f(noise_power.max(1e-20) / ((n as f32) * (bins as f32)));

    // Ephraim-Malah Decision-Directed a priori SNR + Wiener gain + 3-bin frequency smoothing
    // to suppress musical-noise "birdies" while preserving vocal clarity and transients.
    let mut prev_clean_pwr = vec![0.0f32; bins];
    let mut raw_gains = vec![1.0f32; bins];
    let inv_n = 1.0 / (n as f32);
    let dd_alpha = 0.92f32;
    let beta = 0.5 + strength * 2.5;
    let eff_floor = 1.0 - (1.0 - floor_gain) * (strength * 2.0).min(1.0);
    for f in 0..num_frames {
        let spec = &mut spectra[f * bins..(f + 1) * bins];
        for k in 0..bins {
            let p_k = spec[k].norm_sqr();
            let n_k = noise_psd[k];
            if n_k <= 1e-18 {
                raw_gains[k] = 1.0;
                continue;
            }
            let gamma = p_k / n_k;
            let inst_xi = (gamma - 1.0).max(0.0);
            let xi = if f == 0 {
                inst_xi
            } else {
                dd_alpha * (prev_clean_pwr[k] / n_k) + (1.0 - dd_alpha) * inst_xi
            };
            raw_gains[k] = (xi / (xi + beta)).clamp(eff_floor, 1.0);
        }
        // 3-bin frequency smoothing curbs isolated random noise peaks (musical noise).
        for k in 0..bins {
            let g_lo = if k > 0 {
                raw_gains[k - 1]
            } else {
                raw_gains[k]
            };
            let g_hi = if k + 1 < bins {
                raw_gains[k + 1]
            } else {
                raw_gains[k]
            };
            let gain = (0.2 * g_lo + 0.6 * raw_gains[k] + 0.2 * g_hi).clamp(eff_floor, 1.0);
            let p_k = spec[k].norm_sqr();
            prev_clean_pwr[k] = gain * gain * p_k;
            spec[k] *= gain;
        }
        spec[0].im = 0.0;
        if let Some(nyq) = spec.last_mut() {
            nyq.im = 0.0;
        }
    }

    // Pass 2: Parallel inverse STFT + COLA overlap-add.
    let synth_chunk_size = 64usize;
    let synth_chunk =
        |f_start: usize, spec_chunk: &mut [Complex<f32>]| -> (usize, Vec<f32>, Vec<f32>) {
            let count = spec_chunk.len() / bins;
            let local_len = (count - 1) * hop + n;
            let mut local_out = vec![0.0f32; local_len];
            let mut local_w = vec![0.0f32; local_len];
            let mut scratch_inv = c2r.make_scratch_vec();
            let mut time_buf = vec![0.0f32; n];
            for (local, spec) in spec_chunk.chunks_exact_mut(bins).enumerate() {
                let off = local * hop;
                c2r.process_with_scratch(spec, &mut time_buf, &mut scratch_inv)
                    .expect("realfft inverse buffer lengths match plan");
                for i in 0..n {
                    let w = window[i];
                    local_out[off + i] += time_buf[i] * inv_n * w;
                    local_w[off + i] += w * w;
                }
            }
            (f_start * hop, local_out, local_w)
        };

    let mut out_padded = vec![0.0f32; padded_len];
    let mut weight_sum = vec![0.0f32; padded_len];
    if num_frames < synth_chunk_size {
        let (off, lo, lw) = synth_chunk(0, &mut spectra);
        for i in 0..lo.len() {
            out_padded[off + i] += lo[i];
            weight_sum[off + i] += lw[i];
        }
    } else {
        let partials: Vec<(usize, Vec<f32>, Vec<f32>)> = spectra
            .par_chunks_mut(synth_chunk_size * bins)
            .enumerate()
            .map(|(c_idx, sc)| synth_chunk(c_idx * synth_chunk_size, sc))
            .collect();
        for (off, lo, lw) in partials {
            for i in 0..lo.len() {
                out_padded[off + i] += lo[i];
                weight_sum[off + i] += lw[i];
            }
        }
    }

    let mut out = Vec::with_capacity(input.len());
    for i in 0..input.len() {
        let idx = pad_left + i;
        let w = weight_sum[idx];
        let sample = if w > 1e-6 { out_padded[idx] / w } else { 0.0 };
        out.push(if sample.is_finite() { sample } else { 0.0 });
    }
    (
        out,
        DenoiseStats {
            noise_confidence,
            noise_floor_dbfs,
        },
    )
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

    fn speech_like(sr: u32, len: usize, active: impl Fn(usize) -> bool) -> Vec<f32> {
        let mut v = vec![0.0f32; len];
        let mut st: u64 = 0x9e37_79b9_7f4a_7c15;
        for (i, s) in v.iter_mut().enumerate() {
            st ^= st << 13;
            st ^= st >> 7;
            st ^= st << 17;
            let noise = ((st >> 40) as f32 / 16_777_216.0 - 0.5) * 0.004;
            let t = i as f32 / sr as f32;
            let voice = if active(i) {
                0.15 * libm::sinf(2.0 * core::f32::consts::PI * 220.0 * t)
                    + 0.08 * libm::sinf(2.0 * core::f32::consts::PI * 660.0 * t)
            } else {
                0.0
            };
            *s = voice + noise;
        }
        v
    }

    #[test]
    fn continuous_speech_has_low_noise_profile_confidence() {
        let sr = 48_000u32;
        let len = sr as usize * 2;
        let continuous = speech_like(sr, len, |_| true);
        let cfg = SpectralDenoiseConfig {
            strength: 0.8,
            ..Default::default()
        };
        let (out, stats) = spectral_denoise_mono_with_stats(&continuous, sr, &cfg);
        assert!(!out.is_empty());
        assert!(
            stats.noise_confidence < 0.35,
            "continuous speech must not claim a confident noise profile, got {}",
            stats.noise_confidence
        );
        let gated = speech_like(sr, len, |i| !(len / 3..2 * len / 3).contains(&i));
        let (_, paused_stats) = spectral_denoise_mono_with_stats(&gated, sr, &cfg);
        assert!(
            paused_stats.noise_confidence > stats.noise_confidence + 0.15,
            "pauses must raise confidence: continuous={} paused={}",
            stats.noise_confidence,
            paused_stats.noise_confidence
        );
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

    #[test]
    fn decision_directed_denoise_suppresses_noise_deeply_without_hop_ripple() {
        let sr = 48_000u32;
        let sr_f = sr as f32;
        let len = 72_000usize; // 1.5 s
        let tau = core::f32::consts::TAU;
        let mut clean = vec![0.0f32; len];
        let mut noisy = vec![0.0f32; len];
        let mut state: u64 = 0x1234_5678_9abc_def0;
        for i in 0..len {
            let t = i as f32 / sr_f;
            if (24_000..64_000).contains(&i) {
                clean[i] = 0.25 * libm::sinf(tau * 440.0 * t)
                    + 0.12 * libm::sinf(tau * 880.0 * t)
                    + 0.06 * libm::sinf(tau * 1320.0 * t);
            }
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let u = ((state >> 40) as f32) / ((1u32 << 24) as f32);
            let hiss = (u * 2.0 - 1.0) * 0.035;
            let hum = 0.015 * libm::sinf(tau * 60.0 * t);
            noisy[i] = clean[i] + hiss + hum;
        }
        let out = spectral_denoise_mono(&noisy, sr, &SpectralDenoiseConfig::default());
        let in_noise = rms(&noisy[2_400..19_200]);
        let out_noise = rms(&out[2_400..19_200]);
        let red_db = 20.0 * libm::log10f((in_noise / out_noise.max(1e-9)).max(1e-9));
        assert!(
            red_db >= 16.0,
            "expected >= 16 dB stationary noise floor reduction, got {red_db:.2} dB"
        );

        let mut sig = 0.0f64;
        let mut err = 0.0f64;
        for i in 26_000..60_000 {
            sig += (clean[i] as f64).powi(2);
            err += ((out[i] - clean[i]) as f64).powi(2);
        }
        let active_sdr = 10.0 * (sig.max(1e-12) / err.max(1e-12)).log10();
        assert!(
            active_sdr >= 16.0,
            "expected active-voice SDR >= 16 dB, got {active_sdr:.2} dB"
        );

        // 32_768 samples = exactly 64 periods of 93.75 Hz (zero DC leakage in DFT).
        let seg = &out[26_000..26_000 + 32_768];
        let seg_n = seg.len() as f64;
        let (mut dc, mut re, mut im) = (0.0f64, 0.0f64, 0.0f64);
        for (i, &x) in seg.iter().enumerate() {
            let e = x.abs() as f64;
            dc += e;
            let ph = core::f64::consts::TAU * (48_000.0 / 512.0) * (i as f64) / 48_000.0;
            re += e * ph.cos();
            im -= e * ph.sin();
        }
        let rip_db = 20.0
            * ((2.0 * (re * re + im * im).sqrt() / seg_n) / (dc / seg_n).max(1e-12))
                .max(1e-12)
                .log10();
        assert!(
            rip_db < -45.0,
            "93.75 Hz hop-rate ripple too high: {rip_db:.2} dB"
        );
    }
}
