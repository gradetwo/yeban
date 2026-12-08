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
    let mut total_frames = 0usize;
    let mut voiced_frames = 0usize;
    F0_FFT_PLAN.with(|cell| {
        let mut plan = cell.borrow_mut();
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
                if let Some(f0) = estimate_f0_with_plan(
                    &samples[frame_start..frame_start + window],
                    sample_rate,
                    &mut plan,
                ) {
                    voiced_frames += 1;
                    let cents = 1200.0 * (f0 / target_freq).log2();
                    deviations.push(cents);
                }
                frame_start += hop;
            }
        }
    });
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

/// 可复用的实输入 N/2 复 FFT 计划与缓冲（预计算位反转表与旋转因子表，零逐帧分配）。
struct RealFftPlan {
    n: usize,
    m: usize,
    bitrev: Vec<usize>,
    /// 逐级前向旋转因子（按 stage 顺序平铺：长度 `m - 1`）。
    tw_re: Vec<f64>,
    tw_im: Vec<f64>,
    /// 实输入解包 / 打包旋转因子 `cos(2πk/N), sin(2πk/N)`（`k = 0..m`）。
    pack_cos: Vec<f64>,
    pack_sin: Vec<f64>,
    re: Vec<f64>,
    im: Vec<f64>,
    power: Vec<f64>,
}

impl RealFftPlan {
    fn new(n: usize) -> Self {
        let mut plan = Self {
            n: 0,
            m: 0,
            bitrev: Vec::new(),
            tw_re: Vec::new(),
            tw_im: Vec::new(),
            pack_cos: Vec::new(),
            pack_sin: Vec::new(),
            re: Vec::new(),
            im: Vec::new(),
            power: Vec::new(),
        };
        plan.ensure(n);
        plan
    }

    fn ensure(&mut self, n: usize) {
        let n = n.max(4).next_power_of_two();
        if self.n == n {
            return;
        }
        let m = n / 2;
        self.n = n;
        self.m = m;
        self.bitrev.clear();
        self.bitrev.resize(m, 0);
        let bits = m.trailing_zeros();
        for (i, slot) in self.bitrev.iter_mut().enumerate() {
            *slot = i.reverse_bits() >> (usize::BITS - bits);
        }
        self.tw_re.clear();
        self.tw_im.clear();
        self.tw_re.reserve(m);
        self.tw_im.reserve(m);
        let mut half = 1usize;
        while half < m {
            let span = half * 2;
            let step = std::f64::consts::TAU / span as f64;
            for k in 0..half {
                let angle = -step * k as f64;
                self.tw_re.push(angle.cos());
                self.tw_im.push(angle.sin());
            }
            half = span;
        }
        self.pack_cos.clear();
        self.pack_sin.clear();
        self.pack_cos.reserve(m);
        self.pack_sin.reserve(m);
        let pack_step = std::f64::consts::TAU / n as f64;
        for k in 0..m {
            let angle = pack_step * k as f64;
            self.pack_cos.push(angle.cos());
            self.pack_sin.push(angle.sin());
        }
        self.re.resize(m, 0.0);
        self.im.resize(m, 0.0);
        self.power.resize(m + 1, 0.0);
    }

    /// 长度 `m` 的基 2 复 FFT（使用预计算位反转与旋转因子表，SIMD 友好）。
    fn fft_complex(&mut self, inverse: bool) {
        let m = self.m;
        for (i, &j) in self.bitrev.iter().enumerate() {
            if i < j {
                self.re.swap(i, j);
                self.im.swap(i, j);
            }
        }
        let mut tw_offset = 0usize;
        let mut half = 1usize;
        while half < m {
            let span = half * 2;
            let tw_re = &self.tw_re[tw_offset..tw_offset + half];
            let tw_im = &self.tw_im[tw_offset..tw_offset + half];
            let mut base = 0usize;
            if inverse {
                while base < m {
                    let (a_re, b_re) = self.re[base..base + span].split_at_mut(half);
                    let (a_im, b_im) = self.im[base..base + span].split_at_mut(half);
                    for k in 0..half {
                        let wr = tw_re[k];
                        let wi = -tw_im[k];
                        let (ar, ai) = (a_re[k], a_im[k]);
                        let (br, bi) = (b_re[k], b_im[k]);
                        let vr = br * wr - bi * wi;
                        let vi = br * wi + bi * wr;
                        a_re[k] = ar + vr;
                        a_im[k] = ai + vi;
                        b_re[k] = ar - vr;
                        b_im[k] = ai - vi;
                    }
                    base += span;
                }
            } else {
                while base < m {
                    let (a_re, b_re) = self.re[base..base + span].split_at_mut(half);
                    let (a_im, b_im) = self.im[base..base + span].split_at_mut(half);
                    for k in 0..half {
                        let wr = tw_re[k];
                        let wi = tw_im[k];
                        let (ar, ai) = (a_re[k], a_im[k]);
                        let (br, bi) = (b_re[k], b_im[k]);
                        let vr = br * wr - bi * wi;
                        let vi = br * wi + bi * wr;
                        a_re[k] = ar + vr;
                        a_im[k] = ai + vi;
                        b_re[k] = ar - vr;
                        b_im[k] = ai - vi;
                    }
                    base += span;
                }
            }
            tw_offset += half;
            half = span;
        }
        if inverse {
            let scale = 1.0 / m as f64;
            for v in &mut self.re[..m] {
                *v *= scale;
            }
            for v in &mut self.im[..m] {
                *v *= scale;
            }
        }
    }

    /// 计算实信号 `frame` 的零填充线性自相关（结果按偶/奇下标交错存在 `re[lag/2]` / `im[lag/2]`）。
    fn autocorrelation(&mut self, frame: &[f32]) {
        let m = self.m;
        let pairs = frame.len() / 2;
        for k in 0..pairs {
            self.re[k] = f64::from(frame[2 * k]);
            self.im[k] = f64::from(frame[2 * k + 1]);
        }
        if frame.len() % 2 == 1 {
            self.re[pairs] = f64::from(frame[frame.len() - 1]);
            self.im[pairs] = 0.0;
            self.re[pairs + 1..m].fill(0.0);
            self.im[pairs + 1..m].fill(0.0);
        } else {
            self.re[pairs..m].fill(0.0);
            self.im[pairs..m].fill(0.0);
        }

        // 正向实 FFT（N/2 复 FFT）
        self.fft_complex(false);

        let x0 = self.re[0] + self.im[0];
        let xm = self.re[0] - self.im[0];
        self.power[0] = x0 * x0;
        self.power[m] = xm * xm;
        let half_m = m / 2;
        for k in 1..half_m {
            let mk = m - k;
            let (zr1, zi1) = (self.re[k], self.im[k]);
            let (zr2, zi2) = (self.re[mk], self.im[mk]);
            let er = 0.5 * (zr1 + zr2);
            let ei = 0.5 * (zi1 - zi2);
            let or = 0.5 * (zi1 + zi2);
            let oi = 0.5 * (zr2 - zr1);
            let c = self.pack_cos[k];
            let s = self.pack_sin[k];
            // W_N^k * O = (c - i s) * (or + i oi) = (c*or + s*oi) + i*(c*oi - s*or)
            let tr = c * or + s * oi;
            let ti = c * oi - s * or;
            let xr1 = er + tr;
            let xi1 = ei + ti;
            let xr2 = er - tr;
            let xi2 = ei - ti;
            self.power[k] = xr1 * xr1 + xi1 * xi1;
            self.power[mk] = xr2 * xr2 + xi2 * xi2;
        }
        {
            let (zr, zi) = (self.re[half_m], self.im[half_m]);
            self.power[half_m] = zr * zr + zi * zi;
        }

        // 逆向实偶 FFT（功率谱纯实且偶对称，打包成 N/2 复逆 FFT）
        self.re[0] = 0.5 * (self.power[0] + self.power[m]);
        self.im[0] = 0.5 * (self.power[0] - self.power[m]);
        for k in 1..half_m {
            let mk = m - k;
            let pk = self.power[k];
            let pmk = self.power[mk];
            let sum = 0.5 * (pk + pmk);
            let diff = 0.5 * (pk - pmk);
            let c = self.pack_cos[k];
            let s = self.pack_sin[k];
            // W[k] = sum + i * diff * (c + i s) = (sum - diff * s) + i * (diff * c)
            self.re[k] = sum - diff * s;
            self.im[k] = diff * c;
            // W[M-k] = sum + diff * s + i * (diff * c)
            self.re[mk] = sum + diff * s;
            self.im[mk] = diff * c;
        }
        self.re[half_m] = self.power[half_m];
        self.im[half_m] = 0.0;

        self.fft_complex(true);
    }

    #[inline]
    fn autocorr_at(&self, lag: usize) -> f64 {
        if lag & 1 == 0 {
            self.re[lag >> 1]
        } else {
            self.im[lag >> 1]
        }
    }
}

thread_local! {
    static F0_FFT_PLAN: std::cell::RefCell<RealFftPlan> =
        std::cell::RefCell::new(RealFftPlan::new(4096));
}

/// 自相关法估 F0（单帧，单声道 f32；基于实输入 N/2 复 FFT 维纳-辛钦定理，O(N log N)）。
#[must_use]
pub fn estimate_f0(frame: &[f32], sample_rate: u32) -> Option<f32> {
    F0_FFT_PLAN.with(|cell| {
        let mut plan = cell.borrow_mut();
        estimate_f0_with_plan(frame, sample_rate, &mut plan)
    })
}

fn estimate_f0_with_plan(frame: &[f32], sample_rate: u32, plan: &mut RealFftPlan) -> Option<f32> {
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
    let n_fft = (frame.len() + max_lag).next_power_of_two();
    plan.ensure(n_fft);
    plan.autocorrelation(frame);

    let inv_r0 = 1.0 / r0_f64;
    let mut best_lag = min_lag;
    let mut best_value = f64::NEG_INFINITY;
    for lag in min_lag..=max_lag {
        let value = plan.autocorr_at(lag) * inv_r0;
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
            plan.autocorr_at(best_lag - 1) * inv_r0
        } else {
            0.0
        };
        let r_curr = best_value;
        let r_next = if best_lag + 1 < frame.len() {
            plan.autocorr_at(best_lag + 1) * inv_r0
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
