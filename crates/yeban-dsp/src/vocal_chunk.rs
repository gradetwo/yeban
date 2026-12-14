//! 静音感知分块：渲染 chunk 边界规划与分块渲染（P1-2，vocaledit Phase 2 第 5 项）。

use crate::vocal_pitch_shift::{DriftState, PitchShiftConfig, PitchShifter};
use crate::vocal_timemap::{SILENCE_DB, SILENCE_MIN_S};
use std::error::Error;
use std::fmt;

/// RMS hop（秒）：10 ms，与 Phase 1 RMS 跳一致；hop 采样数由采样率推导。
pub const HOP_S: f64 = 0.010;
/// 默认分块目标块长（秒）：OpenTune 分块目标。
pub const DEFAULT_TARGET_CHUNK_S: f64 = 5.0;
/// 默认最小块长（秒）：OpenTune 最小块长。
pub const DEFAULT_MIN_CHUNK_S: f64 = 3.0;
/// 默认可切静音段的最小长度（秒）：保证切点能落在段内且离两端 ≥ 1 hop。
pub const DEFAULT_MIN_CUT_SILENCE_S: f64 = 0.100;
/// 默认 lead-in 交叠长度（秒）：取自切点所在的同一静音段内。
pub const DEFAULT_LEAD_IN_S: f64 = 0.050;

/// 静音感知分块配置：全部阈值与开关均可配置，默认值钉死（见各字段）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChunkPlanConfig {
    /// 分块目标块长（秒）。默认 `5.0`。
    pub target_chunk_s: f64,
    /// 最小块长（秒）：切后每段不得短于此。默认 `3.0`。
    pub min_chunk_s: f64,
    /// 静音判定分贝（RMS 低于此即低能量）。默认 [`SILENCE_DB`]。
    pub silence_db: f64,
    /// 静音最短持续（秒）：短于此的低能量段按换气处理，不按静音吸收。
    pub min_silence_s: f64,
    /// 可切静音段的最小长度（秒）：只有段长 ≥ 此值的静音段才能落刀。
    pub min_cut_silence_s: f64,
    /// lead-in 交叠长度（秒）：交叠渲染时每 chunk 从切点减此值起渲染。
    pub lead_in_s: f64,
}

impl Default for ChunkPlanConfig {
    fn default() -> Self {
        Self {
            target_chunk_s: DEFAULT_TARGET_CHUNK_S,
            min_chunk_s: DEFAULT_MIN_CHUNK_S,
            silence_db: SILENCE_DB,
            min_silence_s: SILENCE_MIN_S,
            min_cut_silence_s: DEFAULT_MIN_CUT_SILENCE_S,
            lead_in_s: DEFAULT_LEAD_IN_S,
        }
    }
}

impl ChunkPlanConfig {
    /// 校验全部字段。不合法时 panic（构造期错误，不应进入渲染）。
    pub fn validate(&self) {
        assert!(
            self.target_chunk_s.is_finite() && self.target_chunk_s > 0.0,
            "target_chunk_s {} must be finite and > 0",
            self.target_chunk_s
        );
        assert!(
            self.min_chunk_s.is_finite() && self.min_chunk_s > 0.0,
            "min_chunk_s {} must be finite and > 0",
            self.min_chunk_s
        );
        assert!(
            self.min_chunk_s <= self.target_chunk_s,
            "min_chunk_s {} exceeds target_chunk_s {}",
            self.min_chunk_s,
            self.target_chunk_s
        );
        assert!(
            self.silence_db.is_finite() && self.silence_db < 0.0,
            "silence_db {} must be finite and < 0",
            self.silence_db
        );
        assert!(
            self.min_silence_s.is_finite() && self.min_silence_s > 0.0,
            "min_silence_s {} must be finite and > 0",
            self.min_silence_s
        );
        assert!(
            self.min_cut_silence_s.is_finite() && self.min_cut_silence_s >= HOP_S,
            "min_cut_silence_s {} must be finite and >= hop {} s",
            self.min_cut_silence_s,
            HOP_S
        );
        assert!(
            self.lead_in_s.is_finite()
                && self.lead_in_s >= 0.0
                && self.lead_in_s <= self.min_cut_silence_s,
            "lead_in_s {} must be finite and in [0, min_cut_silence_s {}]",
            self.lead_in_s,
            self.min_cut_silence_s
        );
    }
}

/// 一段检测到的静音（采样下标，左闭右开）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SilenceSegment {
    /// 静音段起点（采样下标）。
    pub start: usize,
    /// 静音段终点（采样下标，左闭右开）。
    pub end: usize,
}

impl SilenceSegment {
    /// 段长（采样数）。
    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// 段是否为空。
    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }

    /// 段长（秒）。
    pub fn len_s(&self, sample_rate: u32) -> f64 {
        self.len() as f64 / sample_rate as f64
    }

    /// 采样下标是否落在段内。
    pub fn covers(&self, sample: usize) -> bool {
        sample >= self.start && sample < self.end
    }
}

/// 一刀切块点：切点采样下标＋所落的静音段＋交叠用的 lead-in。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkCut {
    /// 切点采样下标（hop 对齐，落在静音段内）。
    pub at: usize,
    /// 切点所落静音段的起点（采样下标）。
    pub silence_start: usize,
    /// 切点所落静音段的终点（采样下标，左闭右开）。
    pub silence_end: usize,
    /// 交叠渲染时下一 chunk 从切点减此采样数起渲染（已钳制到
    pub lead_in_samples: usize,
}

/// 一个 chunk 的起止（采样下标，左闭右开）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkSpan {
    /// chunk 起点（采样下标）。
    pub start: usize,
    /// chunk 终点（采样下标，左闭右开）。
    pub end: usize,
}

impl ChunkSpan {
    /// chunk 长度（采样数）。
    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// chunk 是否为空。
    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }

    /// chunk 长度（秒）。
    pub fn len_s(&self, sample_rate: u32) -> f64 {
        self.len() as f64 / sample_rate as f64
    }
}

/// 分块规划收据：刀、静音段、chunk 与配置快照。
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkPlan {
    /// 采样率（Hz）。
    pub sample_rate: u32,
    /// 输入总采样数。
    pub total_samples: usize,
    /// hop 采样数（10 ms）。
    pub hop_samples: usize,
    /// 全部检测到的静音段（按时间递增）。
    pub silences: Vec<SilenceSegment>,
    /// 全部切块点（按时间递增）。
    pub cuts: Vec<ChunkCut>,
    /// 全部 chunk 起止（按时间递增，覆盖 `[0, total_samples)`）。
    pub chunks: Vec<ChunkSpan>,
    /// 规划所用的配置快照。
    pub config: ChunkPlanConfig,
}

impl ChunkPlan {
    /// 刀数。
    pub fn cut_count(&self) -> usize {
        self.cuts.len()
    }

    /// 输入总长（秒）。
    pub fn total_s(&self) -> f64 {
        self.total_samples as f64 / self.sample_rate as f64
    }
}

/// hop 采样数（10 ms），与 Phase 1 RMS 跳同口径。
fn hop_samples(sample_rate: u32) -> usize {
    (sample_rate as usize * 10 / 1000).max(1)
}

/// 输入 PCM 的 RMS 曲线（20 ms 窗、10 ms 跳），与 Phase 1 同口径；
/// 当 `win == 2 * hop`（常见 44.1/48/88.2/96/192 kHz）时复算前一半跳的能量和，内存读取与平方减半。
fn rms_curve(source: &[f32], sample_rate: u32) -> Vec<f32> {
    let win = (sample_rate as usize * 20 / 1000).max(1);
    let hop = hop_samples(sample_rate);
    if source.is_empty() {
        return Vec::new();
    }
    let frames = source.len().div_ceil(hop);
    let mut curve = Vec::with_capacity(frames);
    #[inline]
    fn sum_sq_slice(slice: &[f32]) -> f64 {
        let mut s0 = 0.0_f64;
        let mut s1 = 0.0_f64;
        let mut s2 = 0.0_f64;
        let mut s3 = 0.0_f64;
        let (chunks, rem) = slice.as_chunks::<4>();
        for &[a, b, c, d] in chunks {
            let a = f64::from(a);
            let b = f64::from(b);
            let c = f64::from(c);
            let d = f64::from(d);
            s0 += a * a;
            s1 += b * b;
            s2 += c * c;
            s3 += d * d;
        }
        let mut sum = (s0 + s1) + (s2 + s3);
        for &sample in rem {
            let value = f64::from(sample);
            sum += value * value;
        }
        sum
    }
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
            curve.push(mean.sqrt() as f32);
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
        curve.push(mean.sqrt() as f32);
        start += hop;
    }
    curve
}

/// 由 RMS 曲线推导每 shifter chunk 的浊音标志：chunk 内 RMS 帧均值
pub fn rms_voiced_flags(
    samples: &[f32],
    sample_rate: u32,
    chunk_samples: usize,
    silence_db: f64,
) -> Vec<bool> {
    assert!(chunk_samples > 0, "chunk_samples must be > 0");
    assert!(
        sample_rate >= crate::MIN_SAMPLE_RATE as u32,
        "sample_rate {sample_rate} is below {}",
        crate::MIN_SAMPLE_RATE
    );
    let rms = rms_curve(samples, sample_rate);
    let hop = hop_samples(sample_rate);
    let threshold = libm::powf(10.0, (silence_db / 20.0) as f32);
    let n_chunks = samples.len().div_ceil(chunk_samples);
    let mut flags = Vec::with_capacity(n_chunks);
    for c in 0..n_chunks {
        let start = c * chunk_samples;
        let end = ((c + 1) * chunk_samples).min(samples.len());
        let first_frame = start.div_ceil(hop);
        let last_frame = end.div_ceil(hop).min(rms.len());
        let mut sum = 0.0_f64;
        let mut count = 0usize;
        for value in &rms[first_frame..last_frame] {
            sum += f64::from(*value);
            count += 1;
        }
        let voiced = if count > 0 {
            (sum / count as f64) as f32 >= threshold
        } else {
            let mut acc = 0.0_f64;
            for sample in &samples[start..end] {
                let value = f64::from(*sample);
                acc += value * value;
            }
            let mean = acc / (end - start).max(1) as f64;
            (mean.sqrt() as f32) >= threshold
        };
        flags.push(voiced);
    }
    flags
}

/// 检测全部静音段（与 Phase 1 `gap_segments` 同算法：持续超过
fn find_silences(
    samples: &[f32],
    sample_rate: u32,
    config: &ChunkPlanConfig,
) -> Vec<SilenceSegment> {
    let rms = rms_curve(samples, sample_rate);
    let hop = hop_samples(sample_rate);
    let hop_s = hop as f64 / sample_rate as f64;
    let threshold = libm::powf(10.0, (config.silence_db / 20.0) as f32);
    let min_run = (config.min_silence_s / hop_s).ceil() as usize;
    let mut silences = Vec::new();
    let mut idx = 0;
    while idx < rms.len() {
        if rms[idx] < threshold {
            let run_start = idx;
            while idx < rms.len() && rms[idx] < threshold {
                idx += 1;
            }
            if idx - run_start >= min_run {
                let start = run_start * hop;
                let end = (idx * hop).min(samples.len());
                if end > start {
                    silences.push(SilenceSegment { start, end });
                }
            }
        } else {
            idx += 1;
        }
    }
    silences
}

/// 规划分块：算出静音段，游走切分。
pub fn plan_chunks(samples: &[f32], sample_rate: u32, config: ChunkPlanConfig) -> ChunkPlan {
    config.validate();
    assert!(
        sample_rate >= crate::MIN_SAMPLE_RATE as u32,
        "sample_rate {sample_rate} is below {}",
        crate::MIN_SAMPLE_RATE
    );
    let hop = hop_samples(sample_rate);
    let n = samples.len();
    let silences = find_silences(samples, sample_rate, &config);
    let target = (config.target_chunk_s * sample_rate as f64).round() as usize;
    let min_chunk = (config.min_chunk_s * sample_rate as f64).ceil() as usize;
    let min_cut = (config.min_cut_silence_s * sample_rate as f64).ceil() as usize;
    let lead_in = (config.lead_in_s * sample_rate as f64).round() as usize;
    let mut cuts: Vec<ChunkCut> = Vec::new();
    let mut cursor = 0usize;
    while n.saturating_sub(cursor) > target {
        let mut found: Option<ChunkCut> = None;
        for seg in &silences {
            if seg.end <= cursor || seg.len() < min_cut {
                continue;
            }
            let mid = (seg.start + seg.end) / 2;
            let mut at = mid / hop * hop;
            if at < seg.start {
                at = seg.start.div_ceil(hop) * hop;
            }
            if at >= seg.end {
                continue;
            }
            if at >= cursor + min_chunk && at <= n.saturating_sub(min_chunk) {
                let lead_in_samples = lead_in.min(at.saturating_sub(seg.start));
                found = Some(ChunkCut {
                    at,
                    silence_start: seg.start,
                    silence_end: seg.end,
                    lead_in_samples,
                });
                break;
            }
        }
        match found {
            Some(cut) => {
                cursor = cut.at;
                cuts.push(cut);
            }
            None => break,
        }
    }
    let mut chunks: Vec<ChunkSpan> = Vec::new();
    if n > 0 {
        let mut start = 0usize;
        for cut in &cuts {
            chunks.push(ChunkSpan { start, end: cut.at });
            start = cut.at;
        }
        chunks.push(ChunkSpan { start, end: n });
    }
    ChunkPlan {
        sample_rate,
        total_samples: n,
        hop_samples: hop,
        silences,
        cuts,
        chunks,
        config,
    }
}

/// 分块渲染错误。
#[derive(Debug, Clone, PartialEq)]
pub enum ChunkError {
    /// 输入与规划不匹配（长度或采样率对不上规划）。
    InvalidInput(String),
    /// 某 chunk 的渲染输出长度不等于输入长度。
    LengthMismatch {
        /// 出错的 chunk 序号（从 0 起）。
        chunk_index: usize,
        /// 期望的输出长度（采样数，等于输入 chunk 长度）。
        expected: usize,
        /// 实际的输出长度（采样数）。
        got: usize,
    },
}

impl fmt::Display for ChunkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChunkError::InvalidInput(msg) => write!(f, "invalid chunked input: {msg}"),
            ChunkError::LengthMismatch {
                chunk_index,
                expected,
                got,
            } => write!(
                f,
                "chunk {chunk_index} rendered {got} samples, expected {expected}"
            ),
        }
    }
}

impl Error for ChunkError {}

/// 分块渲染（硬切）：每 chunk 调一次 `render` 闭包，拼接输出。
pub fn render_chunked<F>(
    samples: &[f32],
    plan: &ChunkPlan,
    mut render: F,
) -> Result<Vec<f32>, ChunkError>
where
    F: FnMut(usize, &[f32]) -> Vec<f32>,
{
    render_chunked_inner(samples, plan, &mut render, false)
}

/// 分块渲染（lead-in 交叠）：每 chunk 从切点减 lead_in 起渲染，拼接
pub fn render_chunked_with_lead_in<F>(
    samples: &[f32],
    plan: &ChunkPlan,
    mut render: F,
) -> Result<Vec<f32>, ChunkError>
where
    F: FnMut(usize, &[f32]) -> Vec<f32>,
{
    render_chunked_inner(samples, plan, &mut render, true)
}

fn render_chunked_inner<F>(
    samples: &[f32],
    plan: &ChunkPlan,
    render: &mut F,
    lead_in: bool,
) -> Result<Vec<f32>, ChunkError>
where
    F: FnMut(usize, &[f32]) -> Vec<f32>,
{
    if samples.len() != plan.total_samples {
        return Err(ChunkError::InvalidInput(format!(
            "samples len {} does not match plan total {}",
            samples.len(),
            plan.total_samples
        )));
    }
    let mut out: Vec<f32> = Vec::with_capacity(samples.len());
    for (index, chunk) in plan.chunks.iter().enumerate() {
        let skip = if lead_in && index > 0 {
            plan.cuts[index - 1].lead_in_samples
        } else {
            0
        };
        let render_start = chunk.start - skip;
        let slice = &samples[render_start..chunk.end];
        let rendered = render(render_start, slice);
        if rendered.len() != slice.len() {
            return Err(ChunkError::LengthMismatch {
                chunk_index: index,
                expected: slice.len(),
                got: rendered.len(),
            });
        }
        out.extend_from_slice(&rendered[skip..]);
    }
    Ok(out)
}

/// 分块移调渲染（硬切，带漂移携带）：每 chunk 新建 [`PitchShifter`] 实例，
pub fn render_chunked_with_drift_carry(
    samples: &[f32],
    plan: &ChunkPlan,
    sample_rate: u32,
    config: PitchShiftConfig,
    voiced: &[bool],
) -> Result<Vec<f32>, ChunkError> {
    render_chunked_shifted_inner(samples, plan, sample_rate, config, voiced, false)
}

/// 分块移调渲染（lead-in 交叠，带漂移携带）：与
pub fn render_chunked_with_drift_carry_and_lead_in(
    samples: &[f32],
    plan: &ChunkPlan,
    sample_rate: u32,
    config: PitchShiftConfig,
    voiced: &[bool],
) -> Result<Vec<f32>, ChunkError> {
    render_chunked_shifted_inner(samples, plan, sample_rate, config, voiced, true)
}

fn render_chunked_shifted_inner(
    samples: &[f32],
    plan: &ChunkPlan,
    sample_rate: u32,
    config: PitchShiftConfig,
    voiced: &[bool],
    lead_in: bool,
) -> Result<Vec<f32>, ChunkError> {
    config.validate();
    if samples.len() != plan.total_samples {
        return Err(ChunkError::InvalidInput(format!(
            "samples len {} does not match plan total {}",
            samples.len(),
            plan.total_samples
        )));
    }
    if sample_rate != plan.sample_rate {
        return Err(ChunkError::InvalidInput(format!(
            "sample_rate {sample_rate} does not match plan sample_rate {}",
            plan.sample_rate
        )));
    }
    let chunk_samples = config.chunk_samples;
    let n_flags = samples.len().div_ceil(chunk_samples);
    if voiced.len() < n_flags {
        return Err(ChunkError::InvalidInput(format!(
            "voiced flags len {} is below {} (ceil(samples / chunk_samples))",
            voiced.len(),
            n_flags
        )));
    }
    let mut out: Vec<f32> = Vec::with_capacity(samples.len());
    let mut carry: Option<DriftState> = None;
    for (index, chunk) in plan.chunks.iter().enumerate() {
        let skip = if lead_in && index > 0 {
            plan.cuts[index - 1].lead_in_samples
        } else {
            0
        };
        let render_start = chunk.start - skip;
        assert_eq!(
            render_start % chunk_samples,
            0,
            "chunked shift render requires chunk starts aligned to chunk_samples {chunk_samples}, got render_start {render_start}"
        );
        let slice = &samples[render_start..chunk.end];
        let mut shifter = PitchShifter::new(sample_rate as f32, config);
        if let Some(state) = &carry {
            shifter.restore_drift(state, render_start);
        }
        let first_flag = render_start / chunk_samples;
        let flag_len = slice.len().div_ceil(chunk_samples);
        let flags = &voiced[first_flag..first_flag + flag_len];
        let (rendered, _) = shifter.process(slice, flags);
        debug_assert_eq!(rendered.len(), slice.len());
        carry = Some(shifter.drift_state());
        out.extend_from_slice(&rendered[skip..]);
    }
    Ok(out)
}
