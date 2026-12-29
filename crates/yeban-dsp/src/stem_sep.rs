//! Classical DSP 4-stem separation (STFT HPSS + Mid/Side center mask + bass crossover).
//!
//! Pure Rust, zero ML weights (`AGENTS.md` Redline 9), deterministic `libm` (`ARCH-DET-001`),
//! with exact sample-wise additive reconstruction (`drums + bass + vocals + other == input`).

use rayon::prelude::*;
use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::{Arc, OnceLock};

/// Configuration for classical STFT 4-stem separation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StemSeparationConfig {
    /// FFT size (clamped to power of 2 in `512..=4096`).
    pub fft_size: usize,
    /// Odd median kernel length for horizontal/vertical HPSS filtering.
    pub hpss_kernel: usize,
    /// Crossover frequency (Hz) separating bass from mid/high harmonic content.
    pub bass_cutoff_hz: f32,
    /// Lower edge (Hz) of the vocal center-mask band.
    pub vocal_low_hz: f32,
    /// Upper edge (Hz) of the vocal center-mask band.
    pub vocal_high_hz: f32,
}

impl Default for StemSeparationConfig {
    fn default() -> Self {
        Self {
            fft_size: 2048,
            hpss_kernel: 17,
            bass_cutoff_hz: 220.0,
            vocal_low_hz: 180.0,
            vocal_high_hz: 6500.0,
        }
    }
}

/// Four stereo stems whose sample-wise sum reconstructs the input stereo signal.
#[derive(Clone, Debug, PartialEq)]
pub struct SeparatedStems {
    /// Percussive / transient stem `(left, right)`.
    pub drums: (Vec<f32>, Vec<f32>),
    /// Low-frequency harmonic stem `(left, right)`.
    pub bass: (Vec<f32>, Vec<f32>),
    /// Center-panned mid-band harmonic stem `(left, right)`.
    pub vocals: (Vec<f32>, Vec<f32>),
    /// Residual harmonic / stereo-side stem `(left, right)`.
    pub other: (Vec<f32>, Vec<f32>),
}

fn clamp_fft_size(n: usize) -> usize {
    let c = n.clamp(512, 4096);
    c.next_power_of_two().clamp(512, 4096)
}

fn hann_window(n: usize) -> Vec<f32> {
    let denom = n.max(1) as f32;
    (0..n)
        .map(|i| 0.5 * (1.0 - libm::cosf(2.0 * core::f32::consts::PI * (i as f32) / denom)))
        .collect()
}

fn raised_cosine_ramp(x: f32, start: f32, end: f32) -> f32 {
    if end <= start {
        return if x >= end { 1.0 } else { 0.0 };
    }
    if x <= start {
        0.0
    } else if x >= end {
        1.0
    } else {
        let t = (x - start) / (end - start);
        0.5 * (1.0 - libm::cosf(core::f32::consts::PI * t))
    }
}

fn median_in_place(scratch: &mut [f32]) -> f32 {
    let mid = scratch.len() / 2;
    let (_, val, _) = scratch.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    *val
}

struct StemFftCache {
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
}

fn cached_stem_fft(n: usize) -> &'static StemFftCache {
    static C512: OnceLock<StemFftCache> = OnceLock::new();
    static C1024: OnceLock<StemFftCache> = OnceLock::new();
    static C2048: OnceLock<StemFftCache> = OnceLock::new();
    static C4096: OnceLock<StemFftCache> = OnceLock::new();
    let slot = match n {
        512 => &C512,
        1024 => &C1024,
        2048 => &C2048,
        _ => &C4096,
    };
    slot.get_or_init(|| {
        let mut planner = RealFftPlanner::<f32>::new();
        let r2c = planner.plan_fft_forward(n);
        let c2r = planner.plan_fft_inverse(n);
        StemFftCache {
            r2c,
            c2r,
            window: hann_window(n),
        }
    })
}

/// Separate a stereo mix into `(drums, bass, vocals, other)` using classical DSP.
#[must_use]
pub fn separate_stems_stereo(
    left: &[f32],
    right: &[f32],
    sample_rate: u32,
    cfg: &StemSeparationConfig,
) -> SeparatedStems {
    let len = left.len().min(right.len());
    if len == 0 || sample_rate == 0 {
        return SeparatedStems {
            drums: (Vec::new(), Vec::new()),
            bass: (Vec::new(), Vec::new()),
            vocals: (Vec::new(), Vec::new()),
            other: (Vec::new(), Vec::new()),
        };
    }

    let n = clamp_fft_size(cfg.fft_size);
    // 75% overlap (hop = n / 4) makes Hann^2 exact COLA (sum == 1.5),
    // eliminates hop-rate amplitude ripple, and doubles transient resolution.
    let hop = n / 4;
    let bins = n / 2 + 1;
    let mut k_size = cfg.hpss_kernel.clamp(3, 31);
    if k_size.is_multiple_of(2) {
        k_size += 1;
    }
    // Vertical (frequency) kernel uses `k_size` bins; horizontal (time) kernel
    // scales to `2 * k_size - 1` frames so 75% overlap preserves physical time span
    // (~350 ms at N=2048, 48 kHz) and does not misclassify decaying kicks/snares as harmonic.
    let half_k_freq = k_size / 2;
    let k_time = (2 * k_size - 1).min(63);
    let half_k_time = k_time / 2;
    let cache = cached_stem_fft(n);
    let window = &cache.window;
    let r2c = &cache.r2c;
    let c2r = &cache.c2r;

    // 3 * hop left padding ensures full 4-frame overlap from sample 0.
    let pad_left = n - hop;
    let total_min = pad_left + len + n;
    let num_frames = ((total_min - n) / hop) + 1;
    let padded_len = (num_frames - 1) * hop + n;

    let mut pad_l = vec![0.0f32; padded_len];
    let mut pad_r = vec![0.0f32; padded_len];
    for i in 0..len {
        let l = left[i];
        let r = right[i];
        pad_l[pad_left + i] = if l.is_finite() { l } else { 0.0 };
        pad_r[pad_left + i] = if r.is_finite() { r } else { 0.0 };
    }

    // Pass 1: Parallel forward STFT into flat contiguous buffers.
    let mut spec_l = vec![Complex::new(0.0f32, 0.0f32); num_frames * bins];
    let mut spec_r = vec![Complex::new(0.0f32, 0.0f32); num_frames * bins];
    let mut mid_mag = vec![0.0f32; num_frames * bins];
    let analyze_chunk = |f_start: usize,
                         sl_chunk: &mut [Complex<f32>],
                         sr_chunk: &mut [Complex<f32>],
                         mag_chunk: &mut [f32]| {
        let mut scratch_fwd = r2c.make_scratch_vec();
        let mut time_buf = vec![0.0f32; n];
        for (local, ((sl, sr_bin), mag)) in sl_chunk
            .chunks_exact_mut(bins)
            .zip(sr_chunk.chunks_exact_mut(bins))
            .zip(mag_chunk.chunks_exact_mut(bins))
            .enumerate()
        {
            let off = (f_start + local) * hop;
            for i in 0..n {
                time_buf[i] = pad_l[off + i] * window[i];
            }
            r2c.process_with_scratch(&mut time_buf, sl, &mut scratch_fwd)
                .expect("realfft forward L length matches plan");
            for i in 0..n {
                time_buf[i] = pad_r[off + i] * window[i];
            }
            r2c.process_with_scratch(&mut time_buf, sr_bin, &mut scratch_fwd)
                .expect("realfft forward R length matches plan");
            for k in 0..bins {
                // Stereo RMS magnitude captures both centered and wide/panned transients.
                mag[k] = libm::sqrtf(0.5 * (sl[k].norm_sqr() + sr_bin[k].norm_sqr()));
            }
        }
    };
    let chunk_frames = 32usize;
    if num_frames < chunk_frames {
        analyze_chunk(0, &mut spec_l, &mut spec_r, &mut mid_mag);
    } else {
        spec_l
            .par_chunks_mut(chunk_frames * bins)
            .zip(spec_r.par_chunks_mut(chunk_frames * bins))
            .zip(mid_mag.par_chunks_mut(chunk_frames * bins))
            .enumerate()
            .for_each(|(c_idx, ((sl, sr_c), mg))| {
                analyze_chunk(c_idx * chunk_frames, sl, sr_c, mg);
            });
    }

    // Transpose `mid_mag` to `[bins][num_frames]` for cache-contiguous horizontal HPSS medians.
    let mut mid_mag_t = vec![0.0f32; bins * num_frames];
    for f in 0..num_frames {
        let row = &mid_mag[f * bins..(f + 1) * bins];
        for (k, &v) in row.iter().enumerate() {
            mid_mag_t[k * num_frames + f] = v;
        }
    }
    // Compute harmonic & percussive medians in parallel across contiguous slices.
    let mut harm_med = vec![0.0f32; num_frames * bins];
    harm_med
        .par_chunks_mut(num_frames)
        .enumerate()
        .for_each(|(k, out_row)| {
            let src_row = &mid_mag_t[k * num_frames..(k + 1) * num_frames];
            let mut med_buf = [0.0f32; 63];
            for (f, dst) in out_row.iter_mut().enumerate() {
                let t_lo = f.saturating_sub(half_k_time);
                let t_hi = (f + half_k_time + 1).min(num_frames);
                let len_w = t_hi - t_lo;
                med_buf[..len_w].copy_from_slice(&src_row[t_lo..t_hi]);
                *dst = median_in_place(&mut med_buf[..len_w]);
            }
        });
    let mut perc_med = vec![0.0f32; num_frames * bins];
    perc_med
        .par_chunks_mut(bins)
        .enumerate()
        .for_each(|(f, out_row)| {
            let src_row = &mid_mag[f * bins..(f + 1) * bins];
            let mut med_buf = [0.0f32; 31];
            for (k, dst) in out_row.iter_mut().enumerate() {
                let k_lo = k.saturating_sub(half_k_freq);
                let k_hi = (k + half_k_freq + 1).min(bins);
                let len_w = k_hi - k_lo;
                med_buf[..len_w].copy_from_slice(&src_row[k_lo..k_hi]);
                *dst = median_in_place(&mut med_buf[..len_w]);
            }
        });

    // Precompute frequency crossover weights.
    let bin_hz = (sample_rate as f32) / (n as f32);
    let bass_cut = cfg.bass_cutoff_hz.max(40.0);
    let voc_lo = cfg.vocal_low_hz.max(40.0);
    let voc_hi = cfg.vocal_high_hz.max(voc_lo + 100.0);
    let mut bass_w = vec![0.0f32; bins];
    let mut vocal_w = vec![0.0f32; bins];
    for k in 0..bins {
        let hz = (k as f32) * bin_hz;
        bass_w[k] = 1.0 - raised_cosine_ramp(hz, bass_cut * 0.75, bass_cut * 1.25);
        let lo_ramp = raised_cosine_ramp(hz, voc_lo * 0.75, voc_lo * 1.15);
        let hi_ramp = 1.0 - raised_cosine_ramp(hz, voc_hi * 0.85, voc_hi * 1.15);
        vocal_w[k] = lo_ramp * hi_ramp;
    }

    let inv_n = 1.0 / (n as f32);
    let synth_chunk_frames = 64usize;
    struct ChunkOla {
        off: usize,
        drums_l: Vec<f32>,
        drums_r: Vec<f32>,
        bass_l: Vec<f32>,
        bass_r: Vec<f32>,
        voc: Vec<f32>,
        weight: Vec<f32>,
    }
    let synth_chunk = |f_start: usize, count: usize| -> ChunkOla {
        let local_len = (count - 1) * hop + n;
        let mut dl = vec![0.0f32; local_len];
        let mut dr = vec![0.0f32; local_len];
        let mut bl = vec![0.0f32; local_len];
        let mut br = vec![0.0f32; local_len];
        let mut vm = vec![0.0f32; local_len];
        let mut wt = vec![0.0f32; local_len];
        let mut scratch_inv = c2r.make_scratch_vec();
        let mut time_buf = vec![0.0f32; n];
        let mut d_spec_l = vec![Complex::new(0.0f32, 0.0f32); bins];
        let mut d_spec_r = vec![Complex::new(0.0f32, 0.0f32); bins];
        let mut b_spec_l = vec![Complex::new(0.0f32, 0.0f32); bins];
        let mut b_spec_r = vec![Complex::new(0.0f32, 0.0f32); bins];
        let mut v_spec = vec![Complex::new(0.0f32, 0.0f32); bins];

        // Only 5 IFFTs per frame (`drums_l/r`, `bass_l/r`, mono `vocals`);
        // `other` is derived as exact algebraic residual in the time domain.
        for local in 0..count {
            let f = f_start + local;
            let off = local * hop;
            let sl = &spec_l[f * bins..(f + 1) * bins];
            let sr_bin = &spec_r[f * bins..(f + 1) * bins];
            let p_row = &perc_med[f * bins..(f + 1) * bins];
            for k in 0..bins {
                let h = harm_med[k * num_frames + f];
                let p = p_row[k];
                // 4th-order scale-normalized Wiener mask sharply rejects harmonic bleed in drums
                // and percussive bleed in harmonic stems without f32 underflow.
                let hp_scale = h.max(p);
                let m_drums = if hp_scale > 1e-12 {
                    let hn = h / hp_scale;
                    let pn = p / hp_scale;
                    let h2 = hn * hn;
                    let p2 = pn * pn;
                    let h4 = h2 * h2;
                    let p4 = p2 * p2;
                    p4 / (h4 + p4)
                } else {
                    0.0
                };
                let m_harm = 1.0 - m_drums;

                let mid = (sl[k] + sr_bin[k]) * 0.5;
                let side = (sl[k] - sr_bin[k]) * 0.5;
                let m_bass = m_harm * bass_w[k];
                let m_rem = m_harm - m_bass;
                let mid_p = mid.norm_sqr();
                let side_p = side.norm_sqr();
                // Excess mid-over-side power: 1.0 for pure center, 0.0 for hard-panned or wide side.
                let centerness = (mid_p - side_p).max(0.0) / (mid_p + side_p + 1e-12);
                let m_vocals = m_rem * vocal_w[k] * centerness;

                d_spec_l[k] = sl[k] * m_drums;
                d_spec_r[k] = sr_bin[k] * m_drums;
                b_spec_l[k] = sl[k] * m_bass;
                b_spec_r[k] = sr_bin[k] * m_bass;
                v_spec[k] = mid * m_vocals;
            }

            let mut ola = |spec: &mut [Complex<f32>], dst: &mut [f32]| {
                spec[0].im = 0.0;
                if let Some(nyq) = spec.last_mut() {
                    nyq.im = 0.0;
                }
                c2r.process_with_scratch(spec, &mut time_buf, &mut scratch_inv)
                    .expect("realfft inverse length matches plan");
                for i in 0..n {
                    dst[off + i] += time_buf[i] * inv_n * window[i];
                }
            };
            ola(&mut d_spec_l, &mut dl);
            ola(&mut d_spec_r, &mut dr);
            ola(&mut b_spec_l, &mut bl);
            ola(&mut b_spec_r, &mut br);
            ola(&mut v_spec, &mut vm);
            for i in 0..n {
                wt[off + i] += window[i] * window[i];
            }
        }
        ChunkOla {
            off: f_start * hop,
            drums_l: dl,
            drums_r: dr,
            bass_l: bl,
            bass_r: br,
            voc: vm,
            weight: wt,
        }
    };

    let mut drums_l = vec![0.0f32; padded_len];
    let mut drums_r = vec![0.0f32; padded_len];
    let mut bass_l = vec![0.0f32; padded_len];
    let mut bass_r = vec![0.0f32; padded_len];
    let mut voc_m = vec![0.0f32; padded_len];
    let mut weight_sum = vec![0.0f32; padded_len];
    let num_chunks = num_frames.div_ceil(synth_chunk_frames);
    let merge = |c: ChunkOla,
                 drums_l: &mut [f32],
                 drums_r: &mut [f32],
                 bass_l: &mut [f32],
                 bass_r: &mut [f32],
                 voc_m: &mut [f32],
                 weight_sum: &mut [f32]| {
        let o = c.off;
        for i in 0..c.weight.len() {
            drums_l[o + i] += c.drums_l[i];
            drums_r[o + i] += c.drums_r[i];
            bass_l[o + i] += c.bass_l[i];
            bass_r[o + i] += c.bass_r[i];
            voc_m[o + i] += c.voc[i];
            weight_sum[o + i] += c.weight[i];
        }
    };
    if num_chunks <= 1 {
        let c = synth_chunk(0, num_frames);
        merge(
            c,
            &mut drums_l,
            &mut drums_r,
            &mut bass_l,
            &mut bass_r,
            &mut voc_m,
            &mut weight_sum,
        );
    } else {
        let partials: Vec<ChunkOla> = (0..num_chunks)
            .into_par_iter()
            .map(|c_idx| {
                let start = c_idx * synth_chunk_frames;
                let count = (num_frames - start).min(synth_chunk_frames);
                synth_chunk(start, count)
            })
            .collect();
        for c in partials {
            merge(
                c,
                &mut drums_l,
                &mut drums_r,
                &mut bass_l,
                &mut bass_r,
                &mut voc_m,
                &mut weight_sum,
            );
        }
    }

    let mut out_dl = Vec::with_capacity(len);
    let mut out_dr = Vec::with_capacity(len);
    let mut out_bl = Vec::with_capacity(len);
    let mut out_br = Vec::with_capacity(len);
    let mut out_vl = Vec::with_capacity(len);
    let mut out_ol = Vec::with_capacity(len);
    let mut out_or = Vec::with_capacity(len);
    for i in 0..len {
        let idx = pad_left + i;
        let w = weight_sum[idx];
        let norm = |v: f32| -> f32 {
            let s = if w > 1e-6 { v / w } else { 0.0 };
            if s.is_finite() { s } else { 0.0 }
        };
        let dl = norm(drums_l[idx]);
        let dr = norm(drums_r[idx]);
        let bl = norm(bass_l[idx]);
        let br = norm(bass_r[idx]);
        let vm = norm(voc_m[idx]);
        let ol = pad_l[idx] - dl - bl - vm;
        let or_ = pad_r[idx] - dr - br - vm;
        out_dl.push(dl);
        out_dr.push(dr);
        out_bl.push(bl);
        out_br.push(br);
        out_vl.push(vm);
        out_ol.push(if ol.is_finite() { ol } else { 0.0 });
        out_or.push(if or_.is_finite() { or_ } else { 0.0 });
    }
    let out_vr = out_vl.clone();

    SeparatedStems {
        drums: (out_dl, out_dr),
        bass: (out_bl, out_br),
        vocals: (out_vl, out_vr),
        other: (out_ol, out_or),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn energy(l: &[f32], r: &[f32]) -> f64 {
        l.iter()
            .zip(r)
            .map(|(&a, &b)| (a as f64) * (a as f64) + (b as f64) * (b as f64))
            .sum()
    }

    #[test]
    fn stems_reconstruct_input_exactly() {
        let sr = 48_000u32;
        let len = 16_384usize;
        let mut left = vec![0.0f32; len];
        let mut right = vec![0.0f32; len];
        for i in 0..len {
            let t = (i as f32) / (sr as f32);
            let bass = 0.25 * libm::sinf(2.0 * core::f32::consts::PI * 80.0 * t);
            let voc = 0.25 * libm::sinf(2.0 * core::f32::consts::PI * 600.0 * t);
            let side = 0.2 * libm::sinf(2.0 * core::f32::consts::PI * 2000.0 * t);
            let click = if i % 4096 == 1024 { 0.5 } else { 0.0 };
            left[i] = bass + voc + side + click;
            right[i] = bass + voc - side + click;
        }
        let stems = separate_stems_stereo(&left, &right, sr, &StemSeparationConfig::default());
        let mut max_err = 0.0f32;
        for i in 0..len {
            let sl = stems.drums.0[i] + stems.bass.0[i] + stems.vocals.0[i] + stems.other.0[i];
            let sr_v = stems.drums.1[i] + stems.bass.1[i] + stems.vocals.1[i] + stems.other.1[i];
            max_err = max_err
                .max((sl - left[i]).abs())
                .max((sr_v - right[i]).abs());
        }
        assert!(
            max_err < 1e-4,
            "stem reconstruction error {max_err} exceeded 1e-4"
        );
    }

    #[test]
    fn separation_concentrates_bass_vocals_and_side_other() {
        let sr = 48_000u32;
        let len = 24_576usize;
        let cfg = StemSeparationConfig::default();

        // 80 Hz centered sine -> bass
        let bass_sig: Vec<f32> = (0..len)
            .map(|i| 0.5 * libm::sinf(2.0 * core::f32::consts::PI * 80.0 * (i as f32) / sr as f32))
            .collect();
        let bs = separate_stems_stereo(&bass_sig, &bass_sig, sr, &cfg);
        let b_total = energy(&bass_sig, &bass_sig);
        let b_ratio = energy(&bs.bass.0, &bs.bass.1) / b_total;
        assert!(
            b_ratio > 0.70,
            "expected bass energy > 70%, got {:.1}%",
            b_ratio * 100.0
        );

        // 600 Hz centered sine -> vocals
        let voc_sig: Vec<f32> = (0..len)
            .map(|i| 0.5 * libm::sinf(2.0 * core::f32::consts::PI * 600.0 * (i as f32) / sr as f32))
            .collect();
        let vs = separate_stems_stereo(&voc_sig, &voc_sig, sr, &cfg);
        let v_total = energy(&voc_sig, &voc_sig);
        let v_ratio = energy(&vs.vocals.0, &vs.vocals.1) / v_total;
        assert!(
            v_ratio > 0.60,
            "expected vocal energy > 60%, got {:.1}%",
            v_ratio * 100.0
        );

        // Hard-panned 2000 Hz stereo sine -> other
        let side_l: Vec<f32> = (0..len)
            .map(|i| {
                0.5 * libm::sinf(2.0 * core::f32::consts::PI * 2000.0 * (i as f32) / sr as f32)
            })
            .collect();
        let side_r = vec![0.0f32; len];
        let os = separate_stems_stereo(&side_l, &side_r, sr, &cfg);
        let o_total = energy(&side_l, &side_r);
        let o_ratio = energy(&os.other.0, &os.other.1) / o_total;
        assert!(
            o_ratio > 0.60,
            "expected side-panned energy > 60% in other, got {:.1}%",
            o_ratio * 100.0
        );
    }

    #[test]
    fn broadband_clicks_concentrate_in_drums() {
        let sr = 48_000u32;
        let len = 24_576usize;
        let mut sig = vec![0.0f32; len];
        for i in (1024..len).step_by(4096) {
            sig[i] = 0.8;
            if i + 1 < len {
                sig[i + 1] = -0.6;
            }
        }
        let stems = separate_stems_stereo(&sig, &sig, sr, &StemSeparationConfig::default());
        let total = energy(&sig, &sig);
        let drums_ratio = energy(&stems.drums.0, &stems.drums.1) / total;
        assert!(
            drums_ratio > 0.50,
            "expected drum clicks > 50% in drums, got {:.1}%",
            drums_ratio * 100.0
        );
    }

    #[test]
    fn hard_panned_stereo_rejected_from_vocals_and_stems_meet_sdr_and_cola_floors() {
        let sr = 48_000u32;
        let sr_f = sr as f32;
        let len = 48_000usize; // 1.0 s mix
        let tau = core::f32::consts::TAU;

        // 1. Hard-panned harmonic signal should stay in `other` with near-zero vocal bleed.
        let pan_l: Vec<f32> = (0..len)
            .map(|i| 0.5 * libm::sinf(tau * 1200.0 * (i as f32) / sr_f))
            .collect();
        let pan_r = vec![0.0f32; len];
        let pan_stems = separate_stems_stereo(&pan_l, &pan_r, sr, &StemSeparationConfig::default());
        let voc_bleed_ratio =
            energy(&pan_stems.vocals.0, &pan_stems.vocals.1) / energy(&pan_l, &pan_r);
        assert!(
            voc_bleed_ratio < 0.02,
            "hard-panned harmonic leaked {:.2}% into vocals (expected < 2%)",
            voc_bleed_ratio * 100.0
        );

        // 2. Multi-stem mix: verify SDR floors, low 50%-hop ripple, and exact reconstruction.
        let mut dl = vec![0.0f32; len];
        let mut dr = vec![0.0f32; len];
        let mut bl = vec![0.0f32; len];
        let mut br = vec![0.0f32; len];
        let mut vl = vec![0.0f32; len];
        let mut vr = vec![0.0f32; len];
        let mut ol = vec![0.0f32; len];
        let mut or_ = vec![0.0f32; len];
        let mut rng: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next_noise = || -> f32 {
            rng = rng
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let u = ((rng >> 40) as f32) / ((1u32 << 24) as f32);
            u * 2.0 - 1.0
        };
        let mut voc_phase = 0.0f32;
        for i in 0..len {
            let t = (i as f32) / sr_f;
            // Kick at 0.0, snare at 0.5, hi-hat every 0.25s
            let mut d_l = 0.0f32;
            let mut d_r = 0.0f32;
            if t < 0.22 {
                let f = 52.0 + 115.0 * libm::expf(-t * 38.0);
                let env = libm::expf(-t * 16.0) * (t / 0.002).min(1.0);
                let k = 0.38 * libm::sinf(tau * f * t) * env;
                d_l += k;
                d_r += k;
            }
            if (0.5..0.66).contains(&t) {
                let dt = t - 0.5;
                let env = libm::expf(-dt * 26.0) * (dt / 0.0015).min(1.0);
                let body = 0.18 * libm::sinf(tau * 185.0 * dt) * libm::expf(-dt * 32.0);
                let snap = 0.24 * next_noise() * env;
                d_l += body + snap;
                d_r += body + snap * 0.92;
            }
            let ht = t % 0.25;
            if ht < 0.045 {
                let env = libm::expf(-ht * 90.0) * (ht / 0.0008).min(1.0);
                let hh = 0.10 * next_noise() * env;
                d_l += hh * 0.85;
                d_r += hh * 1.05;
            }
            dl[i] = d_l;
            dr[i] = d_r;

            let bass = 0.24 * libm::sinf(tau * 82.41 * t) + 0.07 * libm::sinf(tau * 164.82 * t);
            bl[i] = bass;
            br[i] = bass;

            let voc_f = if t < 0.5 { 329.63 } else { 392.00 };
            let vib = 1.0 + 0.008 * libm::sinf(tau * 5.2 * t);
            voc_phase = (voc_phase + tau * voc_f * vib / sr_f) % tau;
            let voc = 0.16 * libm::sinf(voc_phase)
                + 0.09 * libm::sinf(voc_phase * 2.0)
                + 0.05 * libm::sinf(voc_phase * 3.0);
            vl[i] = voc;
            vr[i] = voc;

            ol[i] = 0.11 * libm::sinf(tau * 523.25 * t) + 0.07 * libm::sinf(tau * 659.25 * t + 0.4);
            or_[i] = 0.11 * libm::sinf(tau * 525.10 * t + 1.9)
                + 0.07 * libm::sinf(tau * 783.99 * t + 1.1);
        }
        let ml: Vec<f32> = (0..len).map(|i| dl[i] + bl[i] + vl[i] + ol[i]).collect();
        let mr: Vec<f32> = (0..len).map(|i| dr[i] + br[i] + vr[i] + or_[i]).collect();

        let stems = separate_stems_stereo(&ml, &mr, sr, &StemSeparationConfig::default());
        let sdr = |el: &[f32], er: &[f32], rl: &[f32], rr: &[f32]| -> f64 {
            let mut sig = 0.0f64;
            let mut err = 0.0f64;
            for i in 0..len {
                sig += (rl[i] as f64).powi(2) + (rr[i] as f64).powi(2);
                err += ((el[i] - rl[i]) as f64).powi(2) + ((er[i] - rr[i]) as f64).powi(2);
            }
            10.0 * (sig.max(1e-12) / err.max(1e-12)).log10()
        };
        let sdr_b = sdr(&stems.bass.0, &stems.bass.1, &bl, &br);
        let sdr_v = sdr(&stems.vocals.0, &stems.vocals.1, &vl, &vr);
        let sdr_o = sdr(&stems.other.0, &stems.other.1, &ol, &or_);
        assert!(sdr_b > 11.0, "bass SDR too low: {sdr_b:.2} dB");
        assert!(sdr_v > 7.5, "vocals SDR too low: {sdr_v:.2} dB");
        assert!(sdr_o > 5.5, "other SDR too low: {sdr_o:.2} dB");

        // Check 46.875 Hz (old 50%-overlap hop rate) ripple on steady vocal + wide pad is suppressed.
        let steady_l: Vec<f32> = (0..len)
            .map(|i| {
                let t = (i as f32) / sr_f;
                0.30 * libm::sinf(tau * 600.0 * t) + 0.15 * libm::sinf(tau * 1100.0 * t)
            })
            .collect();
        let steady_r: Vec<f32> = (0..len)
            .map(|i| {
                let t = (i as f32) / sr_f;
                0.30 * libm::sinf(tau * 600.0 * t) - 0.15 * libm::sinf(tau * 1100.0 * t)
            })
            .collect();
        let steady =
            separate_stems_stereo(&steady_l, &steady_r, sr, &StemSeparationConfig::default());
        let mut dc = 0.0f64;
        let mut re = 0.0f64;
        let mut im = 0.0f64;
        // 32_768 samples = exactly 32 periods of 46.875 Hz (zero DC leakage in rectangular DFT).
        let seg = &steady.vocals.0[8_192..40_960];
        let seg_n = seg.len() as f64;
        for (i, &x) in seg.iter().enumerate() {
            let env = x.abs() as f64;
            dc += env;
            let ph = core::f64::consts::TAU * (48_000.0 / 1024.0) * (i as f64) / 48_000.0;
            re += env * ph.cos();
            im -= env * ph.sin();
        }
        let ripple_ratio = (2.0 * (re * re + im * im).sqrt() / seg_n) / (dc / seg_n).max(1e-12);
        let ripple_db = 20.0 * ripple_ratio.max(1e-12).log10();
        assert!(
            ripple_db < -50.0,
            "46.88 Hz hop-rate vocal envelope ripple too high: {ripple_db:.2} dB"
        );
    }
}
