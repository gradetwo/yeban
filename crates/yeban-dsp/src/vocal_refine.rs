//! 本地声学边界精修器（夜半导入侧，离线限定）。

use std::sync::{Arc, OnceLock};

use super::vocal_timemap::GapKind;
use rayon::prelude::*;
use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

/// VOP 搜索半窗（专家 Q28 精修窗：±80 ms）。
pub const REFINE_HALF_WINDOW_S: f64 = 0.080;
/// VOP 判定：带能量需超过本底倍数。
pub const VOP_RISE_RATIO: f32 = 4.0;
/// 浊音判定：归一化自相关峰值阈值。
pub const VOICED_PEAK: f32 = 0.35;

/// 浊音带能量下限（FFT 功率和单位）。归一化自相关峰对近零信号同样
pub const VOICED_BAND_FLOOR: f64 = 50.0;
/// 收音判定：带能量跌落分贝。
pub const OFF_DROP_DB: f32 = 14.0;
/// 收音判定：跌落持续帧数（3 帧 = 30 ms）。
pub const OFF_SUSTAIN_FRAMES: usize = 3;
/// 人工复核线：置信度低于此只标记，不阻塞。
pub const REVIEW_CONFIDENCE: f64 = 0.65;
/// 谐波带：下限 Hz。
pub const BAND_LO_HZ: f64 = 300.0;
/// 谐波带：上限 Hz。
pub const BAND_HI_HZ: f64 = 3000.0;
/// F0 搜索范围：下限 Hz。
pub const F0_MIN_HZ: f64 = 50.0;
/// F0 搜索范围：上限 Hz。
pub const F0_MAX_HZ: f64 = 1000.0;
/// 静音判定分贝（与 timemap 一致）。
pub const SILENCE_DB: f64 = -55.0;
/// 静音最短持续秒。
pub const SILENCE_MIN_S: f64 = 0.030;
/// 起音窗锁定 35 ms（与 timemap 的 LOCK_VOP_S 一致）。
const LOCK_VOP_S: f64 = 0.035;

/// 一帧的声学量。
#[derive(Debug, Clone, Copy)]
struct Frame {
    /// 帧中心时间（take 内秒）。
    time_s: f64,
    /// 300 Hz–3 kHz 带能量（线性）。
    band_energy: f32,
    /// 自相关 F0（Hz，0 表示无可靠峰值）。
    f0_hz: f32,
    /// 归一化自相关峰值。
    peak: f32,
    /// 是否浊音（`peak > VOICED_PEAK` 且 F0 落在范围内，且带能量 ≥
    voiced: bool,
}

/// 精修后的音节边界。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RefinedNote {
    /// 辅音起点（take 内秒）。
    pub pre_s: f64,
    /// 浊音韵母起点 VOP（take 内秒）。
    pub vop_s: f64,
    /// 浊音结束（take 内秒）。
    pub off_s: f64,
    /// 是否锚定成功（未锚定者调用方必须排除出 timemap 输入，做区间合并）。
    pub anchored: bool,
    /// 对齐置信度（0–1）；< 0.65 只标记人工复核。
    pub confidence: f64,
    /// 浊音核内 F0 中位数（Hz；无浊音核时为 0）。
    pub f0_median_hz: f64,
    /// 自相关峰值估计的 HNR（dB；估计值，非临床 HNR）。
    pub hnr_db: f64,
}

/// 换气/静音段。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BreathSpan {
    /// 起止（take 内秒）。
    pub start_s: f64,
    /// 起止（take 内秒）。
    pub end_s: f64,
    /// 成分。
    pub kind: GapKind,
    /// 段内平均 RMS（dBFS）。
    pub rms_db: f64,
}

/// 有调派生段（行 14 ad-lib 检出用）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdlibSpan {
    /// 起止（take 内秒）。
    pub start_s: f64,
    /// 起止（take 内秒）。
    pub end_s: f64,
    /// 段内 F0 中位数（Hz）。
    pub f0_median_hz: f64,
    /// 段内自相关峰值中位数。
    pub autocorr_peak: f64,
}

/// RMS 曲线（20 ms 窗、10 ms 跳），返回 `(帧起始秒, RMS)`；
/// 当 `win == 2 * hop` 时复算相邻半跳的能量和，内存读取与平方减半。
fn rms_curve(source: &[f32], sample_rate: u32) -> Vec<(f64, f32)> {
    let win = (sample_rate as usize * 20 / 1000).max(1);
    let hop = (sample_rate as usize * 10 / 1000).max(1);
    if source.is_empty() {
        return Vec::new();
    }
    let mut curve = Vec::with_capacity(source.len().div_ceil(hop));
    let inv_sr = 1.0 / sample_rate as f64;
    use crate::math::sum_sq_slice;
    if win == hop * 2 {
        let mut prev_start = 0usize;
        let mut prev_end = hop.min(source.len());
        let mut prev_sum = sum_sq_slice(&source[prev_start..prev_end]);
        while prev_start < source.len() {
            let next_start = prev_end;
            let next_end = (next_start + hop).min(source.len());
            let next_sum = if next_start < next_end {
                sum_sq_slice(&source[next_start..next_end])
            } else {
                0.0
            };
            let count = (next_end - prev_start).max(1);
            let mean = (prev_sum + next_sum) / count as f64;
            curve.push((prev_start as f64 * inv_sr, mean.sqrt() as f32));
            prev_start = next_start;
            prev_end = next_end;
            prev_sum = next_sum;
        }
        return curve;
    }
    let mut start = 0;
    while start < source.len() {
        let end = (start + win).min(source.len());
        let mean = sum_sq_slice(&source[start..end]) / (end - start).max(1) as f64;
        curve.push((start as f64 * inv_sr, mean.sqrt() as f32));
        start += hop;
    }
    curve
}

/// 汉宁窗系数。
const REFINE_WIN: usize = 2048;

struct RefineFftCache {
    window: [f64; REFINE_WIN],
    r2c: Arc<dyn RealToComplex<f64>>,
    c2r: Arc<dyn ComplexToReal<f64>>,
}

fn refine_fft_cache() -> &'static RefineFftCache {
    static CACHE: OnceLock<RefineFftCache> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut window = [0.0_f64; REFINE_WIN];
        let denom = (REFINE_WIN - 1) as f64;
        for (i, slot) in window.iter_mut().enumerate() {
            *slot = 0.5 - 0.5 * libm::cos(2.0 * std::f64::consts::PI * i as f64 / denom);
        }
        let mut planner = RealFftPlanner::<f64>::new();
        let r2c = planner.plan_fft_forward(REFINE_WIN);
        let c2r = planner.plan_fft_inverse(REFINE_WIN);
        RefineFftCache { window, r2c, c2r }
    })
}

/// 计算 `[start_s, end_s]` 内全部帧的声学量。帧时间取窗中心。
fn analyze_frames(source: &[f32], sample_rate: u32, start_s: f64, end_s: f64) -> Vec<Frame> {
    let win = REFINE_WIN;
    let hop = 480usize;
    let cache = refine_fft_cache();
    let window = &cache.window;
    let sr = sample_rate as f64;
    let lo_bin = ((BAND_LO_HZ * win as f64 / sr).floor() as usize).max(1);
    let hi_bin = ((BAND_HI_HZ * win as f64 / sr).ceil() as usize).min(win / 2);
    let min_lag = (sr / F0_MAX_HZ).floor() as usize;
    let max_lag = (sr / F0_MIN_HZ).ceil() as usize;
    let lag_hi = max_lag.min(win - 1);
    let lag_count = lag_hi.saturating_sub(min_lag) + 1;
    let first_start = (start_s.max(0.0) * sr) as usize;
    let end = ((end_s.max(0.0) * sr) as usize).min(source.len());
    if first_start >= end {
        return Vec::new();
    }
    let num_frames = (end - first_start - 1) / hop + 1;
    let starts: Vec<usize> = (0..num_frames).map(|idx| first_start + idx * hop).collect();

    let process_chunk = |chunk: &[usize]| -> Vec<Frame> {
        let mut buf = vec![0.0_f64; win];
        let mut spec = vec![Complex::new(0.0_f64, 0.0); win / 2 + 1];
        let mut scratch = vec![
            Complex::new(0.0_f64, 0.0);
            cache.r2c.get_scratch_len().max(cache.c2r.get_scratch_len())
        ];
        let mut out = Vec::with_capacity(chunk.len());
        for &start in chunk {
            let avail = source.len().saturating_sub(start).min(win);
            for i in 0..avail {
                buf[i] = f64::from(source[start + i]) * window[i];
            }
            buf[avail..win].fill(0.0);
            cache
                .r2c
                .process_with_scratch(&mut buf, &mut spec, &mut scratch)
                .expect("realfft forward length matches plan");
            let mut band = 0.0_f64;
            for c in &spec[lo_bin..=hi_bin] {
                band += c.norm_sqr();
            }
            for c in &mut spec {
                *c = Complex::new(c.norm_sqr(), 0.0);
            }
            cache
                .c2r
                .process_with_scratch(&mut spec, &mut buf, &mut scratch)
                .expect("realfft inverse length matches plan");
            let scale = buf[0];
            let mut best_lag = 0usize;
            let mut best_peak = 0.0_f64;
            if scale > 0.0 {
                let inv_scale = 1.0 / scale;
                for (offset, &val) in buf[min_lag..min_lag + lag_count].iter().enumerate() {
                    let value = val * inv_scale;
                    if value > best_peak {
                        best_peak = value;
                        best_lag = min_lag + offset;
                    }
                }
            }
            let mut peak_lag = best_lag as f64;
            if best_lag > min_lag && best_lag + 1 < win && scale > 0.0 {
                let inv_scale = 1.0 / scale;
                let left = buf[best_lag - 1] * inv_scale;
                let center = buf[best_lag] * inv_scale;
                let right = buf[best_lag + 1] * inv_scale;
                let denom = left - 2.0 * center + right;
                if denom.abs() > 1e-12 {
                    let shift = 0.5 * (left - right) / denom;
                    if shift.abs() <= 1.0 {
                        peak_lag = best_lag as f64 + shift;
                    }
                }
            }
            let f0 = if best_peak > 0.0 && peak_lag > 0.0 {
                sr / peak_lag
            } else {
                0.0
            };
            let voiced = best_peak as f32 > VOICED_PEAK
                && (F0_MIN_HZ..=F0_MAX_HZ).contains(&f0)
                && best_lag > min_lag
                && best_lag < lag_hi
                && band >= VOICED_BAND_FLOOR;
            out.push(Frame {
                time_s: (start as f64 + win as f64 / 2.0) / sr,
                band_energy: band as f32,
                f0_hz: if voiced { f0 as f32 } else { 0.0 },
                peak: best_peak as f32,
                voiced,
            });
        }
        out
    };

    if starts.len() < 64 {
        process_chunk(&starts)
    } else {
        starts.par_chunks(64).flat_map(process_chunk).collect()
    }
}

/// 中位数（f64 切片，空返回 0）。
fn median(mut values: Vec<f64>) -> f64 {
    let n = values.len();
    if n == 0 {
        return 0.0;
    }
    let mid = n / 2;
    let cmp = |a: &f64, b: &f64| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal);
    let (lower, hi, _) = values.select_nth_unstable_by(mid, cmp);
    if n % 2 == 1 {
        *hi
    } else {
        let lo = lower.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        (lo + *hi) * 0.5
    }
}

/// VOP 候选判定：浊音帧、显著性（带能量 ≥1% 窗内最大，排除数值噪声）、
fn vop_qualifies(frames: &[Frame], idx: usize, floor: f32, window_max: f32) -> bool {
    let frame = &frames[idx];
    if !frame.voiced {
        return false;
    }
    if frame.band_energy < 0.01 * window_max {
        return false;
    }
    let prev = &frames[idx - 1];
    let rise = (frame.band_energy > VOP_RISE_RATIO * floor
        && prev.band_energy <= VOP_RISE_RATIO * floor)
        || (prev.band_energy > 0.0 && frame.band_energy / prev.band_energy >= 1.5)
        || (idx >= 3
            && frames[idx - 3].band_energy > 0.0
            && frame.band_energy / frames[idx - 3].band_energy >= 2.0);
    if !rise {
        return false;
    }
    let mut next_bands = [0.0_f32; 3];
    let mut count = 0usize;
    for next_frame in frames.iter().skip(idx + 1).take(3) {
        next_bands[count] = next_frame.band_energy;
        count += 1;
    }
    if count == 0 {
        return false;
    }
    let slice = &mut next_bands[..count];
    slice.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    slice[count / 2] >= 0.5 * frame.band_energy
}

/// 在窗内找 VOP，返回帧下标。`closest_to` 为空时取首个合格帧（±80 ms
fn find_vop(
    frames: &[Frame],
    start: f64,
    end: f64,
    floor: f32,
    next_bound: f64,
    closest_to: Option<f64>,
) -> Option<usize> {
    let mut window_max: Option<f32> = None;
    for frame in frames {
        if frame.time_s >= start && frame.time_s <= end && frame.time_s < next_bound {
            window_max = Some(match window_max {
                None => frame.band_energy,
                Some(cur) => {
                    if frame.band_energy > cur {
                        frame.band_energy
                    } else {
                        cur
                    }
                }
            });
        }
    }
    let window_max = window_max?;
    let mut best: Option<usize> = None;
    let mut best_dist = f64::MAX;
    for (idx, frame) in frames.iter().enumerate() {
        if idx == 0 || !(frame.time_s >= start && frame.time_s <= end && frame.time_s < next_bound)
        {
            continue;
        }
        if !vop_qualifies(frames, idx, floor, window_max) {
            continue;
        }
        match closest_to {
            None => return Some(idx),
            Some(target) => {
                let dist = (frame.time_s - target).abs();
                if dist < best_dist {
                    best_dist = dist;
                    best = Some(idx);
                }
            }
        }
    }
    best
}

/// 精修一个音节（单音入口，保留原逐帧语义）。
pub fn refine_note(
    source: &[f32],
    sample_rate: u32,
    coarse_s: f64,
    prev_bound_s: f64,
    next_bound_s: f64,
) -> RefinedNote {
    let floor_start = coarse_s - 0.300;
    let search_end_expanded = coarse_s + 0.300;
    let frames = analyze_frames(
        source,
        sample_rate,
        floor_start,
        next_bound_s.max(search_end_expanded),
    );
    refine_note_from_frames(&frames, coarse_s, prev_bound_s, next_bound_s)
}

/// 整轨预分析帧表：一次性并行跑完 STFT+自相关，供批量 `audio_to_midi_notes` 按 `O(log F)` 切片复用。
#[derive(Debug, Clone)]
pub struct AnalyzedTrack {
    frames: Vec<Frame>,
}

impl AnalyzedTrack {
    /// 对整段单声道音频做一次并行帧分析。
    #[must_use]
    pub fn analyze(source: &[f32], sample_rate: u32) -> Self {
        let total_s = if sample_rate == 0 {
            0.0
        } else {
            source.len() as f64 / f64::from(sample_rate)
        };
        Self {
            frames: analyze_frames(source, sample_rate, 0.0, total_s),
        }
    }

    /// 用预分析帧表精修一个音节（`O(log F)` 定位窗范围，免去重叠 STFT 重算）。
    #[must_use]
    pub fn refine_note(&self, coarse_s: f64, prev_bound_s: f64, next_bound_s: f64) -> RefinedNote {
        let floor_start = coarse_s - 0.300;
        let end_s = next_bound_s.max(coarse_s + 0.300);
        let lo = self.frames.partition_point(|f| f.time_s < floor_start);
        let hi = self.frames.partition_point(|f| f.time_s <= end_s);
        refine_note_from_frames(&self.frames[lo..hi], coarse_s, prev_bound_s, next_bound_s)
    }
}

fn refine_note_from_frames(
    frames: &[Frame],
    coarse_s: f64,
    prev_bound_s: f64,
    next_bound_s: f64,
) -> RefinedNote {
    let search_start = coarse_s - REFINE_HALF_WINDOW_S;
    let search_end = coarse_s + REFINE_HALF_WINDOW_S;
    let search_end_expanded = coarse_s + 0.300;
    let search_start_expanded = coarse_s - 0.300;
    let floor_start = coarse_s - 0.300;
    let mut floor_sorted: Vec<f32> = frames
        .iter()
        .filter(|frame| frame.time_s >= floor_start && frame.time_s < search_start)
        .map(|frame| frame.band_energy)
        .collect();
    let floor = if floor_sorted.is_empty() {
        frames
            .iter()
            .map(|frame| frame.band_energy)
            .fold(f32::MAX, f32::min)
            .max(1e-12)
    } else {
        let mid = floor_sorted.len() / 2;
        let (_, med, _) = floor_sorted.select_nth_unstable_by(mid, |a, b| {
            a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
        });
        med.max(1e-12)
    };
    let vop_idx = find_vop(
        frames,
        search_start.max(prev_bound_s),
        search_end,
        floor,
        next_bound_s,
        None,
    )
    .or_else(|| {
        find_vop(
            frames,
            search_start_expanded.max(prev_bound_s),
            search_end_expanded,
            floor,
            next_bound_s,
            Some(coarse_s),
        )
    });
    let Some(vop_idx) = vop_idx else {
        return RefinedNote {
            pre_s: coarse_s,
            vop_s: coarse_s,
            off_s: coarse_s,
            anchored: false,
            confidence: 0.0,
            f0_median_hz: 0.0,
            hnr_db: -20.0,
        };
    };
    let vop = frames[vop_idx];
    let vop_s = vop.time_s;
    let vowel_band = {
        let mut bands: Vec<f32> = frames
            .iter()
            .filter(|frame| frame.time_s >= vop_s && frame.time_s <= vop_s + 0.100)
            .map(|frame| frame.band_energy)
            .collect();
        if bands.is_empty() {
            vop.band_energy
        } else {
            let mid = bands.len() / 2;
            let (_, med, _) = bands.select_nth_unstable_by(mid, |a, b| {
                a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
            });
            med.max(1e-12)
        }
    };
    let pre_window_start = vop_s - 0.150;
    let threshold = 0.5 * vowel_band;
    let mut j = vop_idx;
    while j > 0 && frames[j].time_s > pre_window_start && frames[j].band_energy >= threshold {
        j -= 1;
    }
    while j > 0
        && frames[j].time_s > pre_window_start
        && frames[j].band_energy < threshold
        && frames[j].band_energy >= VOICED_BAND_FLOOR as f32
    {
        j -= 1;
    }
    let mut pre_s =
        if frames[j].band_energy >= threshold || frames[j].band_energy < VOICED_BAND_FLOOR as f32 {
            frames[j].time_s + 0.010
        } else {
            pre_window_start
        };
    pre_s = pre_s.clamp(prev_bound_s, vop_s);
    let peak_band = frames
        .iter()
        .filter(|frame| frame.time_s >= vop_s && frame.time_s <= (vop_s + 0.500).min(next_bound_s))
        .map(|frame| frame.band_energy)
        .fold(0.0_f32, f32::max)
        .max(1e-12);
    let drop_line = peak_band * libm::powf(10.0, -OFF_DROP_DB / 10.0);
    let mut off_s = next_bound_s;
    let mut run = 0usize;
    let mut last_voiced = vop_s;
    for frame in frames
        .iter()
        .filter(|frame| frame.time_s >= vop_s && frame.time_s <= next_bound_s)
    {
        if frame.voiced {
            last_voiced = frame.time_s;
            run = 0;
        } else if frame.band_energy < drop_line {
            run += 1;
            if run >= OFF_SUSTAIN_FRAMES {
                off_s = last_voiced;
                break;
            }
        } else {
            run = 0;
        }
    }
    if off_s == next_bound_s {
        off_s = last_voiced;
    }
    off_s = off_s.clamp(vop_s, next_bound_s);
    let anchored = off_s - vop_s >= 0.065;
    let core_frames: Vec<&Frame> = frames
        .iter()
        .filter(|frame| {
            frame.time_s >= vop_s + LOCK_VOP_S && frame.time_s <= off_s - 0.030 && frame.voiced
        })
        .collect();
    let core_frames = if core_frames.is_empty() {
        frames
            .iter()
            .filter(|frame| frame.time_s >= vop_s && frame.time_s <= off_s && frame.voiced)
            .collect()
    } else {
        core_frames
    };
    let f0_values: Vec<f64> = core_frames
        .iter()
        .map(|frame| f64::from(frame.f0_hz))
        .collect();
    let f0_median = median(f0_values);
    let peak_values: Vec<f64> = core_frames
        .iter()
        .map(|frame| f64::from(frame.peak))
        .collect();
    let peak_median = median(peak_values).clamp(0.01, 0.99);
    let hnr_db = 10.0 * libm::log10(peak_median / (1.0 - peak_median));
    let mut context_bands: Vec<f32> = frames
        .iter()
        .filter(|frame| frame.time_s >= floor_start && frame.time_s <= search_end)
        .map(|frame| frame.band_energy)
        .collect();
    context_bands.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let local_floor = if context_bands.len() >= 3 {
        context_bands[1].max(1e-12)
    } else {
        floor
    };
    let jump_db = 10.0 * libm::log10(f64::from(vop.band_energy) / f64::from(local_floor));
    let onset_strength = ((jump_db - 3.0) / 17.0).clamp(0.0, 1.0);
    let consistent = if f0_median > 0.0 {
        let total = core_frames.len();
        let good = core_frames
            .iter()
            .filter(|frame| {
                let cents = 1200.0 * libm::log2(f64::from(frame.f0_hz) / f0_median);
                cents.abs() <= 100.0
            })
            .count();
        if total == 0 {
            0.0
        } else {
            good as f64 / total as f64
        }
    } else {
        0.0
    };
    RefinedNote {
        pre_s,
        vop_s,
        off_s,
        anchored,
        confidence: onset_strength * consistent,
        f0_median_hz: f0_median,
        hnr_db,
    }
}

/// 对间隙列表做换气/静音分段（RMS 曲线 + 30 ms 持续门限）。
pub fn breath_spans(source: &[f32], sample_rate: u32, gaps: &[(f64, f64)]) -> Vec<BreathSpan> {
    let rms = rms_curve(source, sample_rate);
    let hop_s = 10.0 / 1000.0;
    let threshold = libm::powf(10.0, (SILENCE_DB / 20.0) as f32);
    let mut spans = Vec::new();
    for (gap_start, gap_end) in gaps {
        if gap_end <= gap_start {
            continue;
        }
        let hop = (sample_rate as usize * 10 / 1000).max(1);
        let start_idx = ((*gap_start * sample_rate as f64) as usize / hop).min(rms.len());
        let end_idx = ((*gap_end * sample_rate as f64) as usize / hop).min(rms.len());
        let min_run = (SILENCE_MIN_S / hop_s).ceil() as usize;
        let mut cursor = *gap_start;
        let mut idx = start_idx;
        while idx < end_idx {
            if rms[idx].1 < threshold {
                let run_start = idx;
                while idx < end_idx && rms[idx].1 < threshold {
                    idx += 1;
                }
                if idx - run_start >= min_run {
                    let seg_start = (run_start as f64 * hop_s).max(cursor);
                    let seg_end = (idx as f64 * hop_s).min(*gap_end);
                    if seg_start > cursor {
                        spans.push(span_with_rms(&rms, cursor, seg_start, GapKind::Breath));
                    }
                    spans.push(span_with_rms(&rms, seg_start, seg_end, GapKind::Silence));
                    cursor = seg_end;
                }
            } else {
                idx += 1;
            }
        }
        if cursor < *gap_end {
            spans.push(span_with_rms(&rms, cursor, *gap_end, GapKind::Breath));
        }
    }
    spans
}

fn span_with_rms(rms: &[(f64, f32)], start_s: f64, end_s: f64, kind: GapKind) -> BreathSpan {
    let lo = rms.partition_point(|&(time, _)| time < start_s);
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for &(time, value) in &rms[lo..] {
        if time >= end_s {
            break;
        }
        sum += f64::from(value);
        count += 1;
    }
    let mean = if count == 0 { 0.0 } else { sum / count as f64 };
    let rms_db = if mean > 0.0 {
        20.0 * libm::log10(mean)
    } else {
        -120.0
    };
    BreathSpan {
        start_s,
        end_s,
        kind,
        rms_db,
    }
}

/// 在休止窗内检出有调派生段：浊音帧 + 自相关峰值 > 0.75 持续 > 200 ms。
pub fn detect_adlib(
    source: &[f32],
    sample_rate: u32,
    rest_windows: &[(f64, f64)],
) -> Vec<AdlibSpan> {
    let mut spans = Vec::new();
    for (win_start, win_end) in rest_windows {
        let frames = analyze_frames(source, sample_rate, *win_start, *win_end);
        let mut run: Vec<&Frame> = Vec::new();
        let flush = |run: &mut Vec<&Frame>, spans: &mut Vec<AdlibSpan>| {
            if run.len() as f64 * 0.010 > 0.200 {
                let f0_values: Vec<f64> = run.iter().map(|frame| f64::from(frame.f0_hz)).collect();
                let peak_values: Vec<f64> = run.iter().map(|frame| f64::from(frame.peak)).collect();
                spans.push(AdlibSpan {
                    start_s: run.first().map(|frame| frame.time_s).unwrap_or(0.0),
                    end_s: run.last().map(|frame| frame.time_s).unwrap_or(0.0),
                    f0_median_hz: median(f0_values),
                    autocorr_peak: median(peak_values),
                });
            }
            run.clear();
        };
        for frame in &frames {
            if frame.voiced && frame.peak > 0.75 {
                run.push(frame);
            } else {
                flush(&mut run, &mut spans);
            }
        }
        flush(&mut run, &mut spans);
    }
    let mut merged: Vec<AdlibSpan> = Vec::new();
    for span in spans {
        if let Some(last) = merged.last_mut()
            && span.start_s - last.end_s < 0.050
        {
            last.end_s = span.end_s;
            continue;
        }
        merged.push(span);
    }
    merged
}

/// 行浊音占比：锚定音节浊音跨度之和 / 首末锚定音节跨度。
pub fn line_voiced_ratio(notes: &[RefinedNote]) -> f64 {
    let anchored: Vec<&RefinedNote> = notes.iter().filter(|note| note.anchored).collect();
    if anchored.len() < 2 {
        return 0.0;
    }
    let voiced: f64 = anchored
        .iter()
        .map(|note| (note.off_s - note.vop_s).max(0.0))
        .sum();
    let span = anchored.last().map(|note| note.off_s).unwrap_or(0.0)
        - anchored.first().map(|note| note.vop_s).unwrap_or(0.0);
    if span <= 0.0 { 0.0 } else { voiced / span }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 合成信号：静音 0.5 s + 噪声辅音 0.1 s + 谐波元音 0.8 s + 静音。
    fn synthetic_syllable(sr: u32) -> Vec<f32> {
        let sr_usize = sr as usize;
        let mut signal = vec![0.0_f32; sr_usize * 2];
        let mut state: u64 = 0x1234_5678_9abc_def0;
        let mut next_noise = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state as f32 / u64::MAX as f32) * 2.0 - 1.0
        };
        for sample in signal
            .iter_mut()
            .skip(sr_usize / 2)
            .take(sr_usize * 6 / 10 - sr_usize / 2)
        {
            *sample = next_noise() * 0.3;
        }
        for (i, sample) in signal
            .iter_mut()
            .enumerate()
            .skip(sr_usize * 6 / 10)
            .take(sr_usize * 14 / 10 - sr_usize * 6 / 10)
        {
            let t = (i - sr_usize * 6 / 10) as f64 / sr as f64;
            let attack = (t / 0.020).min(1.0);
            let phase = 2.0 * std::f64::consts::PI * 150.0 * t;
            let mut value = 0.0;
            for harmonic in 1..=5 {
                value += (phase * harmonic as f64).sin() / harmonic as f64;
            }
            *sample = (value * 0.4 * attack) as f32;
        }
        signal
    }

    #[test]
    fn refine_finds_vop_pre_off_and_f0() {
        let sr = 48_000;
        let signal = synthetic_syllable(sr as u32);
        let note = refine_note(&signal, sr as u32, 0.63, 0.0, 2.0);
        assert!(note.anchored, "synthetic vowel must anchor");
        assert!(
            (note.vop_s - 0.60).abs() <= 0.030,
            "VOP {} must be near 0.60",
            note.vop_s
        );
        assert!(
            note.pre_s <= 0.53 && note.pre_s >= 0.44,
            "pre {} must not miss the consonant (true 0.50; early bias is safe)",
            note.pre_s
        );
        assert!(
            (note.off_s - 1.40).abs() <= 0.050,
            "off {} must be near 1.40",
            note.off_s
        );
        assert!(
            (note.f0_median_hz - 150.0).abs() <= 5.0,
            "F0 {} must be near 150",
            note.f0_median_hz
        );
        assert!(
            note.confidence >= 0.65,
            "confidence {} must clear review line",
            note.confidence
        );
    }

    #[test]
    fn refine_legato_fallback_finds_second_vowel() {
        let sr = 48_000;
        let sr_usize = sr as usize;
        let mut signal = vec![0.0_f32; sr_usize * 2];
        for (i, sample) in signal.iter_mut().enumerate() {
            let t = i as f64 / sr as f64;
            let (freq, amp) = if t < 0.2 {
                (0.0, 0.0)
            } else if t < 0.6 {
                (150.0, 0.4)
            } else if t < 0.65 {
                (200.0, 0.08)
            } else if t < 1.2 {
                (200.0, 0.4)
            } else {
                (0.0, 0.0)
            };
            if freq > 0.0 {
                let phase = 2.0 * std::f64::consts::PI * freq * t;
                let mut value = 0.0;
                for harmonic in 1..=5 {
                    value += (phase * harmonic as f64).sin() / harmonic as f64;
                }
                *sample = (value * amp) as f32;
            }
        }
        let note = refine_note(&signal, sr as u32, 0.68, 0.0, 2.0);
        assert!(note.anchored, "legato second vowel must anchor");
        assert!(
            (note.vop_s - 0.65).abs() <= 0.030,
            "VOP {} must be near 0.65",
            note.vop_s
        );
        assert!(
            (note.f0_median_hz - 200.0).abs() <= 5.0,
            "F0 {} must be near 200",
            note.f0_median_hz
        );
    }

    #[test]
    fn refine_unanchored_on_silence() {
        let sr = 48_000;
        let signal = vec![0.0_f32; sr * 2];
        let note = refine_note(&signal, sr as u32, 1.0, 0.0, 2.0);
        assert!(!note.anchored);
        assert_eq!(note.confidence, 0.0);
    }

    #[test]
    fn refine_tiny_periodic_signal_not_voiced() {
        let sr = 48_000;
        let signal: Vec<f32> = (0..sr * 2)
            .map(|i| {
                (2.0 * std::f64::consts::PI * 300.0 * i as f64 / sr as f64).sin() as f32 * 0.001
            })
            .collect();
        let note = refine_note(&signal, sr as u32, 1.0, 0.0, 2.0);
        assert!(!note.anchored);
    }

    #[test]
    fn breath_spans_split_silence_and_breath() {
        let sr = 48_000;
        let mut signal = vec![0.0_f32; sr * 2];
        for sample in signal.iter_mut().take(sr).skip(sr / 2) {
            *sample = 0.05;
        }
        let spans = breath_spans(&signal, sr as u32, &[(0.4, 1.2)]);
        let silence: Vec<&BreathSpan> = spans
            .iter()
            .filter(|span| span.kind == GapKind::Silence)
            .collect();
        assert!(!silence.is_empty(), "silence part must be detected");
    }
}
