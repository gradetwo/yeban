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
    let hop = n / 2;
    let bins = n / 2 + 1;
    let mut k_size = cfg.hpss_kernel.clamp(3, 31);
    if k_size.is_multiple_of(2) {
        k_size += 1;
    }
    let half_k = k_size / 2;
    let cache = cached_stem_fft(n);
    let window = &cache.window;
    let r2c = &cache.r2c;
    let c2r = &cache.c2r;

    let pad_left = hop;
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
                let mid = (sl[k] + sr_bin[k]) * 0.5;
                mag[k] = mid.norm();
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
            let mut med_buf = [0.0f32; 31];
            for (f, dst) in out_row.iter_mut().enumerate() {
                let t_lo = f.saturating_sub(half_k);
                let t_hi = (f + half_k + 1).min(num_frames);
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
                let k_lo = k.saturating_sub(half_k);
                let k_hi = (k + half_k + 1).min(bins);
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
                let h2 = h * h;
                let p2 = p * p;
                let m_drums = p2 / (h2 + p2 + 1e-12);
                let m_harm = 1.0 - m_drums;

                let mid = (sl[k] + sr_bin[k]) * 0.5;
                let side = (sl[k] - sr_bin[k]) * 0.5;
                let m_bass = m_harm * bass_w[k];
                let m_rem = m_harm - m_bass;
                let mid_p = mid.norm_sqr();
                let side_p = side.norm_sqr();
                let centerness = mid_p / (mid_p + side_p + 1e-12);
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
}
