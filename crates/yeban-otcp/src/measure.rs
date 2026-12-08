//! 量测门（设计稿 §5.3）：量导出文件，不信上报的目标。

use serde_json::{Value, json};

use crate::error::OtcpError;
use crate::pipeline::Note;
use crate::wav::WavData;

/// 量测结果（进收据）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Measurement {
    /// 中位 |偏差|（音分）。
    pub median_cents: f32,
    /// p90 |偏差|（音分）。
    pub p90_cents: f32,
    /// 有声帧检出率（0.0–1.0）。
    pub detection_rate: f32,
    /// 量过的有声帧数。
    pub voiced_frames: usize,
    /// 音符时间段内的总帧数。
    pub total_frames: usize,
    /// 量测门是否通过。
    pub passed: bool,
    /// 导出文件的 `hybridMode`（上报值，原样记录）。
    pub hybrid_mode: bool,
    /// 导出文件的实际后端（上报值，原样记录）。
    pub backend: String,
}

/// 量导出文件并判门。
pub fn measure_export(
    wav: &WavData,
    notes: &[Note],
    gate_cents: f32,
    hybrid_mode: bool,
    backend: &str,
) -> Result<Measurement, OtcpError> {
    if wav.channels != 1 {
        return Err(OtcpError::with_data(
            "otcpMeasureFailed",
            format!("导出文件是 {} 通道，量测只认单声道", wav.channels),
            json!({"channels": wav.channels}),
        ));
    }
    let samples = &wav.samples;
    let sample_rate = wav.sample_rate;
    let window = 2048usize;
    let hop = 1024usize;
    let mut deviations: Vec<f32> = Vec::new();
    let mut scratch = FftScratch::new((window * 2).next_power_of_two());
    let mut total_frames = 0usize;
    let mut voiced_frames = 0usize;
    for note in notes {
        let start = (note.start_content_sec * f64::from(sample_rate)) as usize;
        let end = (note.end_content_sec * f64::from(sample_rate)) as usize;
        if end <= start || start >= samples.len() {
            continue;
        }
        let end = end.min(samples.len());
        let target_freq = midi_to_freq(note.target_midi);
        let mut frame_start = start;
        while frame_start + window <= end {
            total_frames += 1;
            if let Some(f0) = estimate_f0_with_scratch(
                &samples[frame_start..frame_start + window],
                sample_rate,
                &mut scratch,
            ) {
                voiced_frames += 1;
                let cents = 1200.0 * (f0 / target_freq).log2();
                deviations.push(cents);
            }
            frame_start += hop;
        }
    }
    let detection_rate = if total_frames == 0 {
        0.0
    } else {
        voiced_frames as f32 / total_frames as f32
    };
    let (median_cents, p90_cents) = deviation_stats(&mut deviations);
    let passed = total_frames > 0 && median_cents <= gate_cents && detection_rate >= 0.8;
    let measurement = Measurement {
        median_cents,
        p90_cents,
        detection_rate,
        voiced_frames,
        total_frames,
        passed,
        hybrid_mode,
        backend: backend.to_owned(),
    };
    if passed {
        Ok(measurement)
    } else {
        Err(OtcpError::with_data(
            "otcpMeasureFailed",
            format!(
                "量测门未过：中位 |偏差| {median_cents:.1} 音分（上限 {gate_cents}），检出率 {detection_rate:.2}（下限 0.80）"
            ),
            serde_json::to_value(&measurement).unwrap_or(Value::Null),
        ))
    }
}

/// |偏差| 的中位与 p90（就地排序，取绝对值）。
fn deviation_stats(deviations: &mut [f32]) -> (f32, f32) {
    if deviations.is_empty() {
        return (f32::INFINITY, f32::INFINITY);
    }
    let mut abs: Vec<f32> = deviations.iter().map(|d| d.abs()).collect();
    abs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = percentile(&abs, 0.5);
    let p90 = percentile(&abs, 0.9);
    (median, p90)
}

fn percentile(sorted_abs: &[f32], quantile: f32) -> f32 {
    if sorted_abs.is_empty() {
        return f32::INFINITY;
    }
    let index = ((sorted_abs.len() as f32 - 1.0) * quantile).round() as usize;
    sorted_abs[index.min(sorted_abs.len() - 1)]
}

/// MIDI 音高 → 频率（Hz，A4 = 440）。
#[must_use]
pub fn midi_to_freq(midi: f32) -> f32 {
    440.0 * 2f32.powf((midi - 69.0) / 12.0)
}

/// 可复用的基 2 FFT 临时缓冲（避免逐帧堆分配，将自相关从 O(N·L) 降至 O(N log N)）。
struct FftScratch {
    re: Vec<f64>,
    im: Vec<f64>,
}

impl FftScratch {
    fn new(n: usize) -> Self {
        Self {
            re: vec![0.0; n],
            im: vec![0.0; n],
        }
    }

    fn ensure(&mut self, n: usize) {
        if self.re.len() != n {
            self.re.resize(n, 0.0);
            self.im.resize(n, 0.0);
        }
    }
}

fn fft_radix2(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut half = 1usize;
    while half < n {
        let span = half * 2;
        let angle = sign * std::f64::consts::TAU / span as f64;
        let (w_step_re, w_step_im) = (angle.cos(), angle.sin());
        let mut base = 0usize;
        while base < n {
            let (mut wr, mut wi) = (1.0f64, 0.0f64);
            for k in 0..half {
                let idx_a = base + k;
                let idx_b = idx_a + half;
                let (ar, ai) = (re[idx_a], im[idx_a]);
                let (br, bi) = (re[idx_b], im[idx_b]);
                let (vr, vi) = (br * wr - bi * wi, br * wi + bi * wr);
                re[idx_a] = ar + vr;
                im[idx_a] = ai + vi;
                re[idx_b] = ar - vr;
                im[idx_b] = ai - vi;
                let next_wr = wr * w_step_re - wi * w_step_im;
                wi = wr * w_step_im + wi * w_step_re;
                wr = next_wr;
            }
            base += span;
        }
        half = span;
    }
    if inverse {
        let scale = 1.0 / n as f64;
        for v in re.iter_mut() {
            *v *= scale;
        }
        for v in im.iter_mut() {
            *v *= scale;
        }
    }
}

/// 自相关法估 F0（单帧，单声道 f32；基于零填充 FFT 维纳-辛钦定理，O(N log N)）。
#[must_use]
pub fn estimate_f0(frame: &[f32], sample_rate: u32) -> Option<f32> {
    let n_fft = (frame.len().saturating_mul(2)).next_power_of_two();
    let mut scratch = FftScratch::new(n_fft);
    estimate_f0_with_scratch(frame, sample_rate, &mut scratch)
}

fn estimate_f0_with_scratch(
    frame: &[f32],
    sample_rate: u32,
    scratch: &mut FftScratch,
) -> Option<f32> {
    if frame.len() < 512 || sample_rate == 0 {
        return None;
    }
    let r0_f64: f64 = frame.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    let rms = (r0_f64 / frame.len() as f64).sqrt() as f32;
    if rms < 0.001 {
        return None;
    }
    let min_lag = (f64::from(sample_rate) / 660.0).ceil() as usize;
    let max_lag = (f64::from(sample_rate) / 55.0).floor() as usize;
    let max_lag = max_lag.min(frame.len() / 2);
    if max_lag <= min_lag {
        return None;
    }
    if r0_f64 <= 0.0 {
        return None;
    }
    let n_fft = (frame.len() * 2).next_power_of_two();
    scratch.ensure(n_fft);
    for (dst, &src) in scratch.re[..frame.len()].iter_mut().zip(frame.iter()) {
        *dst = f64::from(src);
    }
    scratch.re[frame.len()..n_fft].fill(0.0);
    scratch.im[..n_fft].fill(0.0);
    fft_radix2(&mut scratch.re, &mut scratch.im, false);
    for k in 0..n_fft {
        let r = scratch.re[k];
        let i = scratch.im[k];
        scratch.re[k] = r * r + i * i;
        scratch.im[k] = 0.0;
    }
    fft_radix2(&mut scratch.re, &mut scratch.im, true);

    let inv_r0 = 1.0 / r0_f64;
    let mut best_lag = min_lag;
    let mut best_value = f64::NEG_INFINITY;
    for lag in min_lag..=max_lag {
        let value = scratch.re[lag] * inv_r0;
        if value > best_value {
            best_value = value;
            best_lag = lag;
        }
    }
    if best_value < 0.3 {
        return None;
    }
    let lag_f = {
        let r_prev = if best_lag > 0 {
            scratch.re[best_lag - 1] * inv_r0
        } else {
            0.0
        };
        let r_curr = best_value;
        let r_next = if best_lag + 1 < frame.len() {
            scratch.re[best_lag + 1] * inv_r0
        } else {
            0.0
        };
        let denom = r_prev - 2.0 * r_curr + r_next;
        if denom.abs() > 1e-9 {
            best_lag as f64 + 0.5 * (r_prev - r_next) / denom
        } else {
            best_lag as f64
        }
    };
    let f0 = f64::from(sample_rate) / lag_f;
    if !(55.0..=660.0).contains(&f0) {
        return None;
    }
    Some(f0 as f32)
}
