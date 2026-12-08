//! 音频切片：onset 检测切出片段 → 三变形 → 淡入淡出。

use std::cmp::Ordering;

/// onset 检测的帧跳长（采样）。512 @ 48 kHz ≈ 10.7 ms：切点误差不大于一跳。
pub const DEFAULT_HOP_FRAMES: usize = 512;
/// onset 检测的帧窗长（采样）。1024 @ 48 kHz ≈ 21.3 ms，与跳长 50% 重叠。
pub const DEFAULT_WINDOW_FRAMES: usize = 1024;
/// 自适应阈值系数：阈值 = 局部通量中位数 × 此系数（再与绝对底线取大）。
pub const DEFAULT_THRESHOLD_FACTOR: f32 = 2.0;
/// 绝对底线（dBFS RMS）：帧能量与通量低于此值不触发（静音不切）。
pub const DEFAULT_FLOOR_DB: f32 = -50.0;
/// 两切点之间的最小间隔（毫秒）：小于此间隔的弱峰被强的吞掉。
pub const DEFAULT_MIN_GAP_MS: f32 = 80.0;
/// 淡入时长（毫秒）：chop.py 的"4 ms 淡入"。
pub const FADE_IN_MS: f32 = 4.0;
/// 淡出时长（毫秒）：chop.py 的"10 ms 淡出"。
pub const FADE_OUT_MS: f32 = 10.0;
/// tape 变速比合法域下界（0.25× = 慢 4 倍、低两个八度）。
pub const TAPE_RATE_MIN: f32 = 0.25;
/// tape 变速比合法域上界（4× = 快 4 倍、高两个八度）。
pub const TAPE_RATE_MAX: f32 = 4.0;
/// stretch 拉伸比合法域下界（输出秒 / 输入秒）。
pub const STRETCH_RATE_MIN: f32 = 0.25;
/// stretch 拉伸比合法域上界（输出秒 / 输入秒）。
pub const STRETCH_RATE_MAX: f32 = 4.0;

/// 相对通量下限：通量须 ≥ 帧能量的此比例才算 onset。
pub const RELATIVE_FLUX_MIN: f32 = 0.15;
/// onset 检测的选项（全部有缺省；非法值防御性落回缺省，不 panic）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OnsetOptions {
    /// 帧跳长（采样）。
    pub hop_frames: usize,
    /// 帧窗长（采样）。
    pub window_frames: usize,
    /// 自适应阈值系数。
    pub threshold_factor: f32,
    /// 绝对底线（dBFS RMS）。
    pub floor_db: f32,
    /// 最小间隔（毫秒）。
    pub min_gap_ms: f32,
}

impl Default for OnsetOptions {
    fn default() -> Self {
        Self {
            hop_frames: DEFAULT_HOP_FRAMES,
            window_frames: DEFAULT_WINDOW_FRAMES,
            threshold_factor: DEFAULT_THRESHOLD_FACTOR,
            floor_db: DEFAULT_FLOOR_DB,
            min_gap_ms: DEFAULT_MIN_GAP_MS,
        }
    }
}

impl OnsetOptions {
    /// 钳到合法域的副本：跳长／窗长非零、系数与间隔为正且有限、底线有限。
    #[must_use]
    pub fn sanitised(self) -> Self {
        let defaults = Self::default();
        Self {
            hop_frames: if self.hop_frames > 0 {
                self.hop_frames
            } else {
                defaults.hop_frames
            },
            window_frames: if self.window_frames > 0 {
                self.window_frames
            } else {
                defaults.window_frames
            },
            threshold_factor: if self.threshold_factor.is_finite() && self.threshold_factor > 0.0 {
                self.threshold_factor
            } else {
                defaults.threshold_factor
            },
            floor_db: if self.floor_db.is_finite() {
                self.floor_db
            } else {
                defaults.floor_db
            },
            min_gap_ms: if self.min_gap_ms.is_finite() && self.min_gap_ms > 0.0 {
                self.min_gap_ms
            } else {
                defaults.min_gap_ms
            },
        }
    }
}

/// 切片失败的原因（调用方如实上报，不静默降级）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlicerError {
    /// 变速／拉伸比越界或非有限。
    RateOutOfRange {
        /// 哪一种变形（`"tape"` / `"stretch"`）。
        kind: &'static str,
        /// 给定的比值。
        rate: f32,
        /// 合法域下界。
        min: f32,
        /// 合法域上界。
        max: f32,
    },
}

impl core::fmt::Display for SlicerError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::RateOutOfRange {
                kind,
                rate,
                min,
                max,
            } => write!(
                formatter,
                "{kind} 的比值 {rate} 越界（合法域 {min}..={max}）"
            ),
        }
    }
}

impl std::error::Error for SlicerError {}

/// 非有限样本归零（与 [`crate::shaping`] 同一条理由：`NaN` 会污染
#[inline]
#[must_use]
fn sanitise(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

/// 检测 onset，返回切点（采样下标，升序）。
#[must_use]
pub fn detect_onsets(samples: &[f32], sample_rate: u32, options: &OnsetOptions) -> Vec<usize> {
    let options = options.sanitised();
    if samples.is_empty() || sample_rate == 0 {
        return Vec::new();
    }
    let hop = options.hop_frames;
    let window = options.window_frames.max(hop);
    let n_frames = samples.len().div_ceil(hop);

    let mut prefix = Vec::with_capacity(samples.len() + 1);
    prefix.push(0.0_f64);
    let mut prev = 0.0_f32;
    let mut acc = 0.0_f64;
    for &sample in samples {
        let current = sanitise(sample);
        let diff = current - prev;
        prev = current;
        acc += f64::from(diff * diff);
        prefix.push(acc);
    }
    let mut energy = Vec::with_capacity(n_frames);
    for frame in 0..n_frames {
        let start = frame * hop;
        let end = (start + window).min(samples.len());
        let count = end - start;
        energy.push(if count > 0 {
            ((prefix[end] - prefix[start]) / count as f64) as f32
        } else {
            0.0
        });
    }

    let mut flux = Vec::with_capacity(n_frames);
    for frame in 0..n_frames {
        let prev_energy = if frame == 0 { 0.0 } else { energy[frame - 1] };
        flux.push((energy[frame] - prev_energy).max(0.0));
    }

    let energy_floor = libm::powf(10.0, options.floor_db / 10.0);
    let min_gap = ((options.min_gap_ms / 1000.0) * sample_rate as f32)
        .round()
        .max(1.0) as usize;

    let mut candidates: Vec<(usize, f32)> = Vec::new();
    for frame in 0..n_frames {
        if energy[frame] <= energy_floor || flux[frame] <= energy_floor {
            continue;
        }
        if flux[frame] < RELATIVE_FLUX_MIN * energy[frame] {
            continue;
        }
        let low = frame.saturating_sub(10);
        let high = (frame + 10).min(n_frames - 1);
        let slice = &flux[low..=high];
        let mut window_flux = [0.0f32; 21];
        let len = slice.len();
        window_flux[..len].copy_from_slice(slice);
        let (_, median_ref, _) = window_flux[..len]
            .select_nth_unstable_by(len / 2, |a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
        let median = *median_ref;
        let threshold = (median * options.threshold_factor).max(energy_floor);
        if flux[frame] <= threshold {
            continue;
        }
        let left = if frame == 0 {
            f32::NEG_INFINITY
        } else {
            flux[frame - 1]
        };
        let right = if frame + 1 >= n_frames {
            f32::NEG_INFINITY
        } else {
            flux[frame + 1]
        };
        if flux[frame] < left || flux[frame] < right {
            continue;
        }
        candidates.push((frame, flux[frame]));
    }

    candidates.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
    let mut accepted = std::collections::BTreeSet::new();
    let radius = min_gap.saturating_sub(1);
    for (frame, _) in candidates {
        let onset = frame * hop;
        let lo = onset.saturating_sub(radius);
        let hi = onset.saturating_add(radius);
        if accepted.range(lo..=hi).next().is_none() {
            accepted.insert(onset);
        }
    }
    accepted.into_iter().collect()
}

/// tape 变速变调（`rate` = 输出速率 / 输入速率：`> 1` 变快变高，`< 1` 变慢变低）。
pub fn tape_varispeed(samples: &[f32], rate: f32) -> Result<Vec<f32>, SlicerError> {
    if !rate.is_finite() || rate < TAPE_RATE_MIN || rate > TAPE_RATE_MAX {
        return Err(SlicerError::RateOutOfRange {
            kind: "tape",
            rate,
            min: TAPE_RATE_MIN,
            max: TAPE_RATE_MAX,
        });
    }
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let out_len = ((samples.len() as f64) / f64::from(rate)).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    for index in 0..out_len {
        out.push(catmull_rom(samples, index as f32 * rate));
    }
    Ok(out)
}

/// Catmull-Rom 三次插值（`pos` 是输入坐标，`t` 是小数部分）。
fn catmull_rom(samples: &[f32], pos: f32) -> f32 {
    let len = samples.len();
    let base = pos.floor() as isize;
    let t = pos - base as f32;
    let at = |offset: isize| -> f32 {
        let clamped = offset.clamp(0, (len - 1) as isize) as usize;
        sanitise(samples[clamped])
    };
    let p0 = at(base - 1);
    let p1 = at(base);
    let p2 = at(base + 1);
    let p3 = at(base + 2);
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

/// 淡入淡出（就地）：线性淡入 [`FADE_IN_MS`]、线性淡出 [`FADE_OUT_MS`]。
pub fn apply_fades(samples: &mut [f32], sample_rate: u32) {
    let len = samples.len();
    if len == 0 || sample_rate == 0 {
        return;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fade_in = ((FADE_IN_MS / 1000.0) * sample_rate as f32).round() as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fade_out = ((FADE_OUT_MS / 1000.0) * sample_rate as f32).round() as usize;
    let fade_in = fade_in.min(len / 2);
    let fade_out = fade_out.min(len - fade_in);
    for (index, sample) in samples.iter_mut().enumerate().take(fade_in) {
        *sample *= (index as f32) / (fade_in as f32);
    }
    for index in 0..fade_out {
        let at = len - fade_out + index;
        samples[at] *= ((fade_out - 1 - index) as f32) / (fade_out as f32);
    }
}
