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

    let len = samples.len();
    let mut energy = Vec::with_capacity(n_frames);
    if window.is_multiple_of(hop) {
        // 常见路径（含默认 window=1024, hop=512）：仅按 hop 边界记录 n_frames+1 个前缀点，
        // 省去整段 O(samples.len()) 的 Vec<f64> 分配，同时按完全相同顺序累加保证逐位一致。
        let span_hops = window / hop;
        let mut hop_prefix = Vec::with_capacity(n_frames + 1);
        hop_prefix.push(0.0_f64);
        let mut prev = 0.0_f32;
        let mut acc = 0.0_f64;
        for chunk in samples.chunks(hop) {
            if chunk.iter().all(|s| s.is_finite()) {
                for &current in chunk {
                    let diff = current - prev;
                    prev = current;
                    acc += f64::from(diff * diff);
                }
            } else {
                for &sample in chunk {
                    let current = sanitise(sample);
                    let diff = current - prev;
                    prev = current;
                    acc += f64::from(diff * diff);
                }
            }
            hop_prefix.push(acc);
        }
        for frame in 0..n_frames {
            let start = frame * hop;
            let end = (start + window).min(len);
            let count = end - start;
            let end_block = (frame + span_hops).min(n_frames);
            energy.push(if count > 0 {
                ((hop_prefix[end_block] - hop_prefix[frame]) / count as f64) as f32
            } else {
                0.0
            });
        }
    } else {
        // 任意 window 路径：只收集各帧的 start/end 边界检查点，同样免去 O(samples.len()) 缓冲。
        let mut start_acc = vec![0.0_f64; n_frames];
        let mut end_acc = vec![0.0_f64; n_frames];
        let mut prev = 0.0_f32;
        let mut acc = 0.0_f64;
        let mut next_start_frame = 0usize;
        let mut next_end_frame = 0usize;
        let mut next_start_pos = 0usize;
        let mut next_end_pos = window.min(len);
        for (idx, &sample) in samples.iter().enumerate() {
            while next_start_frame < n_frames && idx == next_start_pos {
                start_acc[next_start_frame] = acc;
                next_start_frame += 1;
                next_start_pos = next_start_frame.saturating_mul(hop);
            }
            while next_end_frame < n_frames && idx == next_end_pos {
                end_acc[next_end_frame] = acc;
                next_end_frame += 1;
                next_end_pos = next_end_frame
                    .saturating_mul(hop)
                    .saturating_add(window)
                    .min(len);
            }
            let current = sanitise(sample);
            let diff = current - prev;
            prev = current;
            acc += f64::from(diff * diff);
        }
        while next_start_frame < n_frames && len == next_start_pos {
            start_acc[next_start_frame] = acc;
            next_start_frame += 1;
            next_start_pos = next_start_frame.saturating_mul(hop);
        }
        while next_end_frame < n_frames && len == next_end_pos {
            end_acc[next_end_frame] = acc;
            next_end_frame += 1;
            next_end_pos = next_end_frame
                .saturating_mul(hop)
                .saturating_add(window)
                .min(len);
        }
        for frame in 0..n_frames {
            let start = frame * hop;
            let end = (start + window).min(len);
            let count = end - start;
            energy.push(if count > 0 {
                ((end_acc[frame] - start_acc[frame]) / count as f64) as f32
            } else {
                0.0
            });
        }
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
        // 先做 2 次相邻比较过滤非局部峰，跳过约 70% 的 21 点中位数选择。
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
        candidates.push((frame, flux[frame]));
    }

    // Chronological refractory suppression: always keep the earliest transient in a cluster so
    // raising `min_gap_ms` merges later hits into the first slice instead of dropping the leading
    // audio segment before `onsets[0]`.
    let mut accepted = Vec::new();
    let mut last_accepted: Option<usize> = None;
    for (frame, _) in candidates {
        let onset = frame * hop;
        if last_accepted.is_none_or(|prev| onset >= prev.saturating_add(min_gap)) {
            accepted.push(onset);
            last_accepted = Some(onset);
        }
    }
    accepted
}

/// tape 带限截止占输入采样率的比例分子：加速（`rate > 1`）截止频率
/// = `TAPE_BANDLIMIT_CUTOFF / rate × 采样率`（即输出 Nyquist 的 96%），
/// 降速（`rate < 1`）截止 = `TAPE_BANDLIMIT_CUTOFF × 采样率`
/// （源 Nyquist 的 96%），截止以上内容被抗混叠/抗镜像滤除，
/// 调用方须在回执里披露（ISS-MY8J5P6U-08230C、ISS-MY9ZFUZF-80AE50）。
pub const TAPE_BANDLIMIT_CUTOFF: f64 = 0.48;

/// tape 变速变调（`rate` = 输出速率 / 输入速率：`> 1` 变快变高，`< 1` 变慢变低）。
///
/// 加速与降速都走 Blackman 窗 sinc 带限重采样：加速截止
/// [`TAPE_BANDLIMIT_CUTOFF`] / `rate`，降速截止
/// [`TAPE_BANDLIMIT_CUTOFF`]（源 Nyquist 的 96%）。通带内真频保真，
/// 折叠混叠与插值镜像深抑制。旧零相位 Butterworth 预滤波
/// （截止 0.42/`rate`）+ Catmull-Rom 把 Nyquist 内真频压掉
/// 24 dB、镜像相对主频仅 −16.8 dB（ISS-MY8J5P6U-08230C）；
/// 降速旧 Catmull-Rom 路径真频衰减至 5.3 dB、镜像相对主频
/// 仅 −1.7 dB（ISS-MY9ZFUZF-80AE50）。`rate == 1` 为恒等，
/// 不施加截止。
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
    if rate > 1.0 && samples.len() >= 4 {
        let fc = TAPE_BANDLIMIT_CUTOFF / f64::from(rate);
        #[allow(clippy::cast_possible_truncation)]
        let half = (64.0 * f64::from(rate)).ceil() as isize;
        return Ok(bandlimited_varispeed(samples, rate, out_len, fc, half));
    }
    if rate < 1.0 && samples.len() >= 4 {
        // 降速输出 Nyquist 在源域为 0.5/rate > 0.5，不折叠混叠，
        // 但源离散镜像（fs - f）会按 rate 映射泄漏，须带限 sinc
        // 压制；截止取源 Nyquist 的 96%，半长 128 个输入采样。
        return Ok(bandlimited_varispeed(
            samples,
            rate,
            out_len,
            TAPE_BANDLIMIT_CUTOFF,
            128,
        ));
    }
    let src = samples;
    let mut out = Vec::with_capacity(out_len);
    let len = src.len();
    if len >= 4 && src.iter().all(|s| s.is_finite()) {
        // 找到满足 base >= 1 且 base + 2 < len 的内部区间，省去逐样本 clamp 与 is_finite 分支。
        let max_interior_base = len - 3;
        let mut index = 0usize;
        while index < out_len {
            let pos = index as f32 * rate;
            let base = pos.floor() as isize;
            if base >= 1 {
                break;
            }
            out.push(catmull_rom(src, pos));
            index += 1;
        }
        while index < out_len {
            let pos = index as f32 * rate;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let base = pos.floor() as usize;
            if base > max_interior_base {
                break;
            }
            let t = pos - base as f32;
            let w = &src[base - 1..base + 3];
            let (p0, p1, p2, p3) = (w[0], w[1], w[2], w[3]);
            let t2 = t * t;
            let t3 = t2 * t;
            out.push(
                0.5 * ((2.0 * p1)
                    + (-p0 + p2) * t
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                    + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3),
            );
            index += 1;
        }
        while index < out_len {
            out.push(catmull_rom(src, index as f32 * rate));
            index += 1;
        }
    } else {
        for index in 0..out_len {
            out.push(catmull_rom(src, index as f32 * rate));
        }
    }
    Ok(out)
}

/// 带限重采样：Blackman 窗 sinc 核，半长 `half` 个输入采样，
/// 截止 `fc`（归一化频率）。端点外以端值延拓（与旧预滤波的
/// 直流预充同义，避免边界振铃）。
fn bandlimited_varispeed(
    samples: &[f32],
    rate: f32,
    out_len: usize,
    fc: f64,
    half: isize,
) -> Vec<f32> {
    let last = (samples.len() - 1) as isize;
    let mut out = Vec::with_capacity(out_len);
    for index in 0..out_len {
        let pos = index as f64 * f64::from(rate);
        #[allow(clippy::cast_possible_truncation)]
        let center = pos.floor() as isize;
        let mut acc = 0.0_f64;
        for offset in -half..=half {
            let idx = center + offset;
            let d = pos - idx as f64;
            let u = d / half as f64;
            if !(-1.0..=1.0).contains(&u) {
                continue;
            }
            let cos_pi_u = libm::cos(core::f64::consts::PI * u);
            let window = 0.42 + 0.5 * cos_pi_u + 0.08 * (2.0 * cos_pi_u * cos_pi_u - 1.0);
            let kernel = if d == 0.0 {
                2.0 * fc
            } else {
                libm::sin(2.0 * core::f64::consts::PI * fc * d) / (core::f64::consts::PI * d)
            };
            acc += f64::from(sanitise(samples[idx.clamp(0, last) as usize])) * kernel * window;
        }
        #[allow(clippy::cast_possible_truncation)]
        out.push(acc as f32);
    }
    out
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
    crate::math::hermite4(at(base - 1), at(base), at(base + 1), at(base + 2), t)
}

/// 计算单声道/逐声道缓冲的淡入淡出帧数上限。
fn fade_bounds(len: usize, sample_rate: u32) -> (usize, usize) {
    if len == 0 || sample_rate == 0 {
        return (0, 0);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fade_in = ((FADE_IN_MS / 1000.0) * sample_rate as f32).round() as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fade_out = ((FADE_OUT_MS / 1000.0) * sample_rate as f32).round() as usize;
    let fade_in = fade_in.min(len / 2);
    let fade_out = fade_out.min(len - fade_in);
    (fade_in, fade_out)
}

/// 淡入淡出（就地）：Hann 余弦淡入 [`FADE_IN_MS`]、Hann 余弦淡出 [`FADE_OUT_MS`]。
pub fn apply_fades(samples: &mut [f32], sample_rate: u32) {
    let len = samples.len();
    let (fade_in, fade_out) = fade_bounds(len, sample_rate);
    if fade_in > 0 {
        let step = core::f64::consts::PI / (fade_in as f64);
        samples[0] = 0.0;
        apply_hann_chebyshev(&mut samples[1..fade_in], step, 1, -1.0);
    }
    if fade_out > 0 {
        // t_i = (N - 1 - i) / N ⇒ cos(π·t_i) = -cos(π·(i + 1) / N)
        // 故 0.5 * (1 - cos(π·t_i)) = 0.5 + 0.5 * cos(π·(i + 1) / N)
        let step = core::f64::consts::PI / (fade_out as f64);
        apply_hann_chebyshev(&mut samples[len - fade_out..len], step, 1, 1.0);
    }
}

/// 对**交错**多声道缓冲逐声道施加同样的淡入淡出（避免为无变形切片
/// 复制整片单声道数据再交错）。
pub fn apply_fades_interleaved(samples: &mut [f32], channels: usize, sample_rate: u32) {
    if channels == 0 || !samples.len().is_multiple_of(channels) {
        return;
    }
    let frames = samples.len() / channels;
    let (fade_in, fade_out) = fade_bounds(frames, sample_rate);
    if fade_in > 0 {
        let step = core::f64::consts::PI / (fade_in as f64);
        let mut gains = vec![1.0_f32; fade_in];
        gains[0] = 0.0;
        apply_hann_chebyshev(&mut gains[1..], step, 1, -1.0);
        for (frame, &gain) in gains.iter().enumerate().take(fade_in) {
            let base = frame * channels;
            for channel in 0..channels {
                samples[base + channel] *= gain;
            }
        }
    }
    if fade_out > 0 {
        let step = core::f64::consts::PI / (fade_out as f64);
        let mut gains = vec![1.0_f32; fade_out];
        apply_hann_chebyshev(&mut gains, step, 1, 1.0);
        let start = frames - fade_out;
        for (frame, &gain) in gains.iter().enumerate().take(fade_out) {
            let base = (start + frame) * channels;
            for channel in 0..channels {
                samples[base + channel] *= gain;
            }
        }
    }
}

/// 4 路并行 Chebyshev 余弦递推（`f64` 状态，消除标量依赖链并允许 SIMD 向量化）。
///
/// 数值误差界：递推步数 `M = N / 4`，`f64` 递推误差上界 `O(M² · ε_f64)`（`ε_f64 ≈ 2.22e-16`）。
/// 384 kHz 10 ms 淡出（`N = 3840, M = 960`）误差 `< 1e-9`，即使 384 kHz 500 ms 长淡出
/// （`N = 192_000, M = 48_000`）仍低于 `f32` 半个 ULP（`5.96e-8` / −144.5 dBFS）。
#[inline]
fn apply_hann_chebyshev(slice: &mut [f32], step: f64, start_k: usize, sign: f64) {
    let n = slice.len();
    if n == 0 {
        return;
    }
    let k4 = 2.0 * libm::cos(4.0 * step);
    let mut c_prev = [
        libm::cos((start_k as f64 - 4.0) * step),
        libm::cos((start_k as f64 - 3.0) * step),
        libm::cos((start_k as f64 - 2.0) * step),
        libm::cos((start_k as f64 - 1.0) * step),
    ];
    let mut c_curr = [
        libm::cos((start_k as f64) * step),
        libm::cos((start_k as f64 + 1.0) * step),
        libm::cos((start_k as f64 + 2.0) * step),
        libm::cos((start_k as f64 + 3.0) * step),
    ];
    let half_sign = 0.5 * sign;
    let (chunks, rem) = slice.as_chunks_mut::<4>();
    for chunk in chunks {
        for lane in 0..4 {
            #[allow(clippy::cast_possible_truncation)]
            let gain = (0.5 + half_sign * c_curr[lane]) as f32;
            chunk[lane] *= gain;
            let c_next = k4 * c_curr[lane] - c_prev[lane];
            c_prev[lane] = c_curr[lane];
            c_curr[lane] = c_next;
        }
    }
    for (lane, s) in rem.iter_mut().enumerate() {
        #[allow(clippy::cast_possible_truncation)]
        let gain = (0.5 + half_sign * c_curr[lane]) as f32;
        *s *= gain;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 容差依据：输出为 `f32` 采样，24-bit 量化底噪约 −144.5 dBFS（`f32` 1 ULP ≈ `1.19e-7`）。
    /// 取 `4 * f32::EPSILON`（`≈ 4.77e-7`，约 −126.4 dBFS）作为逐点 `f64::cos` 真值容差上限，
    /// 覆盖 48 / 192 / 384 kHz 标准淡入淡出及 384 kHz 500 ms 长淡出。
    #[test]
    fn hann_chebyshev_matches_exact_cos_across_sample_rates_and_long_fades() {
        const TOL: f32 = 4.0 * f32::EPSILON;

        for &sr in &[48_000u32, 192_000, 384_000] {
            let len = (sr as usize) / 20; // 50 ms > fade_in (4 ms) + fade_out (10 ms)
            let mut got = vec![1.0f32; len];
            apply_fades(&mut got, sr);

            let fade_in = ((FADE_IN_MS / 1000.0) * sr as f32).round() as usize;
            let fade_out = ((FADE_OUT_MS / 1000.0) * sr as f32).round() as usize;
            let mut expected = vec![1.0f32; len];
            expected[0] = 0.0;
            for (i, slot) in expected[1..fade_in].iter_mut().enumerate() {
                let k = (i + 1) as f64;
                *slot = (0.5 - 0.5 * libm::cos(k * core::f64::consts::PI / fade_in as f64)) as f32;
            }
            for (i, slot) in expected[len - fade_out..len].iter_mut().enumerate() {
                let k = (i + 1) as f64;
                *slot = (0.5 + 0.5 * libm::cos(k * core::f64::consts::PI / fade_out as f64)) as f32;
            }
            let max_err = got
                .iter()
                .zip(&expected)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(
                max_err <= TOL,
                "apply_fades @{sr} Hz max_err={max_err:.3e} exceeds TOL={TOL:.3e}"
            );
        }

        // 长淡出：384 kHz × 500 ms = 192_000 采样（原 f32 递推在此已发散至 1.0）
        let long_n = 192_000usize;
        let step = core::f64::consts::PI / (long_n as f64);
        let mut long_got = vec![1.0f32; long_n];
        apply_hann_chebyshev(&mut long_got, step, 1, 1.0);
        let mut long_max_err = 0.0f32;
        for (i, &actual) in long_got.iter().enumerate() {
            let expected = (0.5 + 0.5 * libm::cos(((i + 1) as f64) * step)) as f32;
            long_max_err = long_max_err.max((actual - expected).abs());
        }
        assert!(
            long_max_err <= TOL,
            "long fade (384 kHz 500 ms, N={long_n}) max_err={long_max_err:.3e} exceeds TOL={TOL:.3e}"
        );
    }

    #[test]
    fn detect_onsets_keeps_earliest_hit_when_min_gap_merges_cluster() {
        let sr = 48_000u32;
        let mut audio = vec![0.0f32; sr as usize];
        // Earlier weaker transient at 0.20s, followed 60ms later by a stronger transient at 0.26s.
        for i in 0..480 {
            audio[9_600 + i] = 0.25 * (1.0 - i as f32 / 480.0);
        }
        for i in 0..480 {
            audio[12_480 + i] = 0.95 * (1.0 - i as f32 / 480.0);
        }
        let opts = OnsetOptions {
            min_gap_ms: 150.0,
            ..OnsetOptions::default()
        };
        let onsets = detect_onsets(&audio, sr, &opts);
        assert_eq!(
            onsets.len(),
            1,
            "cluster within min_gap_ms must merge into one slice: {onsets:?}"
        );
        assert!(
            onsets[0] < 11_000,
            "earliest hit (~9600) must be preserved as onsets[0], got {}",
            onsets[0]
        );
    }

    #[test]
    fn tape_varispeed_bandlimited_deeply_suppresses_aliasing() {
        let sr = 48_000.0_f64;
        let n = 16_384usize;
        let input: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / sr;
                (0.35 * libm::sin(2.0 * core::f64::consts::PI * 1000.0 * t)
                    + 0.35 * libm::sin(2.0 * core::f64::consts::PI * 18_000.0 * t))
                    as f32
            })
            .collect();
        let out = tape_varispeed(&input, 1.5).expect("rate 1.5 valid");
        let seg = &out[512..out.len() - 512];
        let dft_amp = |freq_hz: f64| -> f64 {
            let m = seg.len();
            let (mut re, mut im) = (0.0_f64, 0.0_f64);
            for (i, &s) in seg.iter().enumerate() {
                let w = 0.5 * (1.0 - libm::cos(2.0 * core::f64::consts::PI * i as f64 / m as f64));
                let ph = 2.0 * core::f64::consts::PI * freq_hz * i as f64 / sr;
                re += f64::from(s) * w * libm::cos(ph);
                im -= f64::from(s) * w * libm::sin(ph);
            }
            4.0 * libm::hypot(re, im) / m as f64
        };
        let sig = dft_amp(1500.0);
        let alias = dft_amp(21_000.0);
        let rej_db = 20.0 * libm::log10((alias / sig.max(1e-12)).max(1e-12));
        assert!(
            rej_db < -60.0,
            "tape_varispeed(1.5x) 18kHz 镜像混叠应低于 -60 dB，实际 {rej_db:.1} dB"
        );
    }

    /// ISS-MY8J5P6U-08230C：15 kHz tape:1.5 的真频 22.5 kHz 仍在
    /// Nyquist 内，须保真（≥ −3 dB），且 1.5 kHz 镜像相对主频须
    /// 深抑制（< −60 dB）；15 kHz tape:2 折叠 18 kHz 残留 < −60 dB。
    /// 旧 Butterworth 预滤波 + Catmull-Rom：主频 −24.1 dB、镜像
    /// 相对主频仅 −16.8 dB（本判据红）。
    #[test]
    fn tape_varispeed_upward_preserves_passband_and_suppresses_mirror() {
        let sr = 48_000.0_f64;
        let amp_at = |out: &[f32], freq_hz: f64| -> f64 {
            let seg = &out[1024..out.len() - 1024];
            let m = seg.len();
            let (mut re, mut im) = (0.0_f64, 0.0_f64);
            for (i, &s) in seg.iter().enumerate() {
                let w = 0.5 * (1.0 - libm::cos(2.0 * core::f64::consts::PI * i as f64 / m as f64));
                let ph = 2.0 * core::f64::consts::PI * freq_hz * i as f64 / sr;
                re += f64::from(s) * w * libm::cos(ph);
                im -= f64::from(s) * w * libm::sin(ph);
            }
            4.0 * libm::hypot(re, im) / m as f64
        };
        let input: Vec<f32> = (0..48_000usize)
            .map(|i| {
                (0.7 * libm::sin(2.0 * core::f64::consts::PI * 15_000.0 * i as f64 / sr)) as f32
            })
            .collect();
        let out15 = tape_varispeed(&input, 1.5).expect("rate 1.5 valid");
        let main = amp_at(&out15, 22_500.0);
        let mirror = amp_at(&out15, 1_500.0);
        let main_db = 20.0 * libm::log10(main / 0.7);
        let mirror_db = 20.0 * libm::log10((mirror / main.max(1e-12)).max(1e-12));
        assert!(
            main_db > -3.0,
            "tape:1.5 真频 22.5kHz 应保真 > -3 dB，实际 {main_db:.1} dB"
        );
        assert!(
            mirror_db < -60.0,
            "tape:1.5 1.5kHz 镜像相对主频应 < -60 dB，实际 {mirror_db:.1} dB"
        );
        let out2 = tape_varispeed(&input, 2.0).expect("rate 2 valid");
        let alias_db = 20.0 * libm::log10((amp_at(&out2, 18_000.0) / 0.7).max(1e-12));
        assert!(
            alias_db < -60.0,
            "tape:2 折叠 18kHz 残留应 < -60 dB，实际 {alias_db:.1} dB"
        );
    }

    /// ISS-MY9ZFUZF-80AE50：降速（rate<1）同样须带限 sinc。
    /// 旧 Catmull-Rom 路径实测：20 kHz tape:0.5 真频 10 kHz 衰减
    /// 3.23 dB、镜像 14 kHz 相对主频仅 −6.94 dBc；23 kHz tape:0.5
    /// 镜像相对主频仅 −1.71 dBc。修复后通带真频保真 ≤0.5 dB、
    /// 镜像相对主频 < −60 dBc。
    #[test]
    fn tape_varispeed_downward_preserves_passband_and_suppresses_mirror() {
        let sr = 48_000.0_f64;
        let amp_at = |out: &[f32], freq_hz: f64| -> f64 {
            let seg = &out[2048..out.len() - 2048];
            let m = seg.len();
            let (mut re, mut im) = (0.0_f64, 0.0_f64);
            for (i, &s) in seg.iter().enumerate() {
                let w = 0.5 * (1.0 - libm::cos(2.0 * core::f64::consts::PI * i as f64 / m as f64));
                let ph = 2.0 * core::f64::consts::PI * freq_hz * i as f64 / sr;
                re += f64::from(s) * w * libm::cos(ph);
                im -= f64::from(s) * w * libm::sin(ph);
            }
            4.0 * libm::hypot(re, im) / m as f64
        };
        let sine = |freq_hz: f64| -> Vec<f32> {
            (0..48_000usize)
                .map(|i| {
                    (0.5 * libm::sin(2.0 * core::f64::consts::PI * freq_hz * i as f64 / sr)) as f32
                })
                .collect()
        };
        // (输入频率, rate, 真频, 镜像频率, 是否断言真频保真)
        for (freq, rate, main_hz, mirror_hz, check_main) in [
            (20_000.0, 0.5_f32, 10_000.0, 14_000.0, true),
            (15_000.0, 0.5, 7_500.0, 16_500.0, true),
            (20_000.0, 0.25, 5_000.0, 7_000.0, true),
            (20_000.0, 0.75, 15_000.0, 21_000.0, true),
            // 23 kHz 已在截止（0.48×48k=23.04 kHz）过渡带内，
            // 只断言镜像深抑制，不断言真频幅度。
            (23_000.0, 0.5, 11_500.0, 12_500.0, false),
        ] {
            let out = tape_varispeed(&sine(freq), rate).expect("downward rate valid");
            let main = amp_at(&out, main_hz);
            let mirror = amp_at(&out, mirror_hz);
            if check_main {
                let main_db = 20.0 * libm::log10(main / 0.5);
                assert!(
                    main_db.abs() <= 0.5,
                    "tape:{rate} 输入 {freq}Hz 真频 {main_hz}Hz 应保真 ≤0.5 dB，实际 {main_db:.2} dB"
                );
            }
            let mirror_db = 20.0 * libm::log10((mirror / main.max(1e-12)).max(1e-12));
            assert!(
                mirror_db < -60.0,
                "tape:{rate} 输入 {freq}Hz 镜像 {mirror_hz}Hz 相对主频应 < -60 dBc，实际 {mirror_db:.1} dBc"
            );
        }
    }
}
