//! Silence detection, strip-silence segmentation, and leading/trailing silence trimming.
//!
//! All transcendentals use `libm` for L1 cross-platform determinism (`ARCH-DET-001`).

/// Parameters for short-time RMS silence detection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SilenceOptions {
    /// Absolute RMS threshold in dBFS below which a window is considered silent.
    pub threshold_db: f32,
    /// Minimum duration (ms) of silence required to split two active regions.
    pub min_silence_ms: f32,
    /// Minimum duration (ms) for an active region to be retained.
    pub min_active_ms: f32,
    /// Padding (ms) added to both edges of each kept active region.
    pub pad_ms: f32,
    /// RMS analysis window length (ms).
    pub window_ms: f32,
}

impl Default for SilenceOptions {
    fn default() -> Self {
        Self {
            threshold_db: -48.0,
            min_silence_ms: 120.0,
            min_active_ms: 40.0,
            pad_ms: 10.0,
            window_ms: 10.0,
        }
    }
}

/// Sample-indexed half-open active audio region `[start, end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveRegion {
    /// Inclusive start frame index.
    pub start: usize,
    /// Exclusive end frame index.
    pub end: usize,
}

fn ms_to_frames(ms: f32, sample_rate: u32) -> usize {
    if !ms.is_finite() || ms <= 0.0 || sample_rate == 0 {
        return 0;
    }
    let frames = (ms as f64) * (sample_rate as f64) / 1000.0;
    if frames <= 0.0 {
        0
    } else {
        frames.round() as usize
    }
}

/// Detect active (non-silent) regions in a mono signal.
#[must_use]
pub fn detect_active_regions(
    mono: &[f32],
    sample_rate: u32,
    opts: &SilenceOptions,
) -> Vec<ActiveRegion> {
    if mono.is_empty() || sample_rate == 0 {
        return Vec::new();
    }
    let threshold_db = if opts.threshold_db.is_finite() {
        opts.threshold_db
    } else {
        SilenceOptions::default().threshold_db
    };
    let threshold = libm::powf(10.0, threshold_db / 20.0);
    let win = ms_to_frames(opts.window_ms, sample_rate).clamp(1, mono.len());
    let min_silence = ms_to_frames(opts.min_silence_ms, sample_rate);
    let min_active = ms_to_frames(opts.min_active_ms, sample_rate);
    let pad = ms_to_frames(opts.pad_ms, sample_rate);

    let mut raw: Vec<ActiveRegion> = Vec::new();
    let mut in_active = false;
    let mut active_start = 0usize;
    let mut pos = 0usize;
    while pos < mono.len() {
        let end = (pos + win).min(mono.len());
        let mut sum_sq = 0.0f64;
        for &s in &mono[pos..end] {
            let v = if s.is_finite() { s as f64 } else { 0.0 };
            sum_sq += v * v;
        }
        let rms = libm::sqrtf((sum_sq / (end - pos) as f64) as f32);
        let is_active = rms >= threshold;
        if is_active && !in_active {
            in_active = true;
            active_start = pos;
        } else if !is_active && in_active {
            in_active = false;
            raw.push(ActiveRegion {
                start: active_start,
                end: pos,
            });
        }
        pos = end;
    }
    if in_active {
        raw.push(ActiveRegion {
            start: active_start,
            end: mono.len(),
        });
    }
    if raw.is_empty() {
        return Vec::new();
    }

    // Merge inter-region gaps shorter than min_silence.
    let mut merged: Vec<ActiveRegion> = Vec::with_capacity(raw.len());
    for region in raw {
        if let Some(last) = merged.last_mut()
            && region.start.saturating_sub(last.end) < min_silence
        {
            last.end = region.end;
            continue;
        }
        merged.push(region);
    }

    // Discard short blips below min_active.
    let filtered: Vec<ActiveRegion> = merged
        .into_iter()
        .filter(|r| r.end.saturating_sub(r.start) >= min_active)
        .collect();
    if filtered.is_empty() {
        return Vec::new();
    }

    // Expand by pad_ms clamped to signal bounds and coalesce overlapping regions.
    let mut padded: Vec<ActiveRegion> = Vec::with_capacity(filtered.len());
    for region in filtered {
        let start = region.start.saturating_sub(pad);
        let end = region.end.saturating_add(pad).min(mono.len());
        if let Some(last) = padded.last_mut()
            && start <= last.end
        {
            last.end = last.end.max(end);
            continue;
        }
        padded.push(ActiveRegion { start, end });
    }
    padded
}

/// Return the outer active span trimming leading and trailing silence.
#[must_use]
pub fn trim_silence_bounds(
    mono: &[f32],
    sample_rate: u32,
    opts: &SilenceOptions,
) -> Option<ActiveRegion> {
    let regions = detect_active_regions(mono, sample_rate, opts);
    let first = regions.first()?;
    let last = regions.last()?;
    Some(ActiveRegion {
        start: first.start,
        end: last.end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_tone(frames: usize, amp: f32, freq_hz: f32, sample_rate: u32) -> Vec<f32> {
        let sr = sample_rate as f32;
        (0..frames)
            .map(|i| {
                let t = (i as f32) / sr;
                amp * libm::sinf(2.0 * core::f32::consts::PI * freq_hz * t)
            })
            .collect()
    }

    #[test]
    fn all_silence_returns_empty_and_none() {
        let silence = vec![0.0f32; 4800];
        let opts = SilenceOptions::default();
        assert!(detect_active_regions(&silence, 48_000, &opts).is_empty());
        assert_eq!(trim_silence_bounds(&silence, 48_000, &opts), None);
    }

    #[test]
    fn trim_leading_and_trailing_silence() {
        let sr = 10_000;
        let mut buf = vec![0.0f32; 3_000]; // 300 ms silence
        buf.extend(make_tone(2_000, 0.5, 440.0, sr)); // 200 ms tone
        buf.extend(vec![0.0f32; 3_000]); // 300 ms silence
        let opts = SilenceOptions {
            threshold_db: -30.0,
            min_silence_ms: 100.0,
            min_active_ms: 40.0,
            pad_ms: 10.0,
            window_ms: 10.0,
        };
        let bounds = trim_silence_bounds(&buf, sr, &opts).expect("tone must be detected");
        assert!(bounds.start >= 2_800 && bounds.start <= 3_000);
        assert!(bounds.end >= 5_000 && bounds.end <= 5_200);
    }

    #[test]
    fn strip_silence_separates_two_bursts() {
        let sr = 10_000;
        let mut buf = vec![0.0f32; 1_000];
        buf.extend(make_tone(1_500, 0.6, 440.0, sr));
        buf.extend(vec![0.0f32; 2_500]); // 250 ms gap
        buf.extend(make_tone(1_500, 0.6, 660.0, sr));
        buf.extend(vec![0.0f32; 1_000]);
        let opts = SilenceOptions {
            threshold_db: -30.0,
            min_silence_ms: 120.0,
            min_active_ms: 40.0,
            pad_ms: 10.0,
            window_ms: 10.0,
        };
        let regions = detect_active_regions(&buf, sr, &opts);
        assert_eq!(regions.len(), 2, "expected 2 bursts: {regions:?}");
        assert!(regions[0].end < regions[1].start);
    }
}
