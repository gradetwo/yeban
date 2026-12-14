//! 连续流式 timemap 人声对齐：单实例 [`signalsmith_stretch::Stretch`] 渲染。

use signalsmith_stretch::Stretch;

/// 起音窗锁定：VOP 之前多少秒锁定 1.0（专家 Q28：10 ms）。
pub const LOCK_PRE_S: f64 = 0.010;
/// 起音窗锁定：VOP 之后多少秒锁定 1.0（专家 Q28：35 ms）。
pub const LOCK_VOP_S: f64 = 0.035;
/// 收音尾锁定：voiced_end 之前多少秒锁定 1.0（专家 Q28：30 ms）。
pub const LOCK_RELEASE_S: f64 = 0.030;
/// 渲染钳制下限：单块输入步长不低于 1 采样。
pub const MIN_STEP: usize = 1;
/// 渲染钳制上限：单块输入步长不超过 4 倍输出块（专家 Q16 骨架的 `[1,
pub const MAX_STEP_MULTIPLIER: usize = 4;
/// 固定输出块长度（采样），5 ms @ 48 kHz。
pub const OUT_CHUNK: usize = 240;
/// 静音判定：RMS 低于此分贝即视为真静音（可自由伸缩，听感上仍是本底）。
pub const SILENCE_DB: f64 = -55.0;
/// 静音最短持续：短于此的低能量段按换气处理，不按静音吸收。
pub const SILENCE_MIN_S: f64 = 0.030;
/// 拉伸实例的固定种子：任意固定值，只求逐轮相同。
pub const STRETCH_SEED: i64 = 0;

/// 拉伸实例配置：探针修正后的两种合法构造（二选一）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StretchConfig {
    /// `Stretch::new(1, 2400, 480)`：块 2400、间隔 480（50 ms / 10 ms）。
    Custom2400_480,
    /// `Stretch::preset_default(1, sample_rate)`：48 kHz 时块 5760、间隔 1440。
    PresetDefault,
}

/// 输出时间 → 输入时间的分段线性映射。
#[derive(Debug, Clone, PartialEq)]
pub struct PiecewiseTimeMap {
    /// `(输出秒, 输入秒)` 拐点，按输出秒严格递增。
    pub knots: Vec<(f64, f64)>,
}

impl PiecewiseTimeMap {
    /// 构造映射。拐点必须按输出秒严格递增，且至少两个点。
    pub fn new(mut knots: Vec<(f64, f64)>) -> Self {
        assert!(knots.len() >= 2, "timemap needs at least two knots");
        knots.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        for pair in knots.windows(2) {
            assert!(
                pair[1].0 > pair[0].0,
                "timemap knots must be strictly increasing"
            );
        }
        Self { knots }
    }

    /// 输出时间 `out_s` 对应的输入时间（秒）。区间外斜率 1.0 延伸。
    pub fn map(&self, out_s: f64) -> f64 {
        let knots = &self.knots;
        if out_s <= knots[0].0 {
            return knots[0].1 + (out_s - knots[0].0);
        }
        let last = knots.len() - 1;
        if out_s >= knots[last].0 {
            return knots[last].1 + (out_s - knots[last].0);
        }
        let idx = knots
            .partition_point(|knot| knot.0 <= out_s)
            .saturating_sub(1);
        let (x0, y0) = knots[idx];
        let (x1, y1) = knots[idx + 1];
        let t = (out_s - x0) / (x1 - x0);
        y0 + t * (y1 - y0)
    }

    /// 输出区间 `[out_start, out_end]` 的拉伸倍数（输出秒 / 输入秒）。
    pub fn rate(&self, out_start: f64, out_end: f64) -> f64 {
        if out_end <= out_start {
            return 1.0;
        }
        let in_len = self.map(out_end) - self.map(out_start);
        if in_len <= 0.0 {
            return 1.0;
        }
        (out_end - out_start) / in_len
    }
}

/// 一个音节的精修边界（take 内秒）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyllableIn {
    /// 辅音起点（能量谷回溯值）。
    pub pre_s: f64,
    /// 浊音韵母起点（VOP）。
    pub vop_s: f64,
    /// 浊音结束。
    pub off_s: f64,
}

/// 一个音节的乐谱目标（行相对秒）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyllableTarget {
    /// 目标 VOP（行相对秒）。
    pub vop_s: f64,
}

/// 间隙成分：行内间隙在映射中的处理方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapKind {
    /// 真静音：自由伸缩（听感仍是本底）。
    Silence,
    /// 换气/清音：锁定 1.0。
    Breath,
}

/// 构造后的一段区间（用于门检与诊断）。`rate` 为需求拉伸倍数
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuiltInterval {
    /// 区间种类：`true` 为浊音核（参与门检），`false` 为锁定/间隙段。
    pub is_voiced_core: bool,
    /// 输出起止（行相对秒）。
    pub out_start: f64,
    /// 输出起止（行相对秒）。
    pub out_end: f64,
    /// 需求拉伸倍数。
    pub rate: f64,
    /// 钳制后拉伸倍数。
    pub rate_clamped: f64,
}

/// 速率钳制事件：可观测信号，绝不静默。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClampEvent {
    /// 输出时间（行相对秒）。
    pub out_s: f64,
    /// 需求拉伸倍数。
    pub requested_rate: f64,
    /// 钳制后拉伸倍数。
    pub clamped_rate: f64,
}

/// 构造选项。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimemapOptions {
    /// 浊音核渲染钳制区间（专家 Q13：`[0.60, 1.65]`）。
    pub core_clamp: (f64, f64),
    /// 换气段允许区间（被迫时才压缩到 0.9，绝不拉长）。
    pub breath_range: (f64, f64),
    /// 静音判定分贝。
    pub silence_db: f64,
}

impl Default for TimemapOptions {
    fn default() -> Self {
        Self {
            core_clamp: (0.60, 1.65),
            breath_range: (0.90, 1.0),
            silence_db: SILENCE_DB,
        }
    }
}

/// 构造结果。
#[derive(Debug, Clone)]
pub struct TimemapBuild {
    /// 分段线性映射。
    pub map: PiecewiseTimeMap,
    /// 全部区间（门检用浊音核区间）。
    pub intervals: Vec<BuiltInterval>,
    /// 速率钳制事件（空表示无钳制）。
    pub clamps: Vec<ClampEvent>,
    /// 非致命警告（如钳制溢出导致拐点被跳过）。
    pub warnings: Vec<String>,
}

/// 输入 PCM 的 RMS 曲线（20 ms 窗、10 ms 跳），用于静音/换气分类。
/// 当 `win == 2 * hop` 时复算相邻半跳的能量和，内存读取与平方减半，结果与原公式一致。
fn rms_curve(source: &[f32], sample_rate: u32) -> Vec<f32> {
    let win = (sample_rate as usize * 20 / 1000).max(1);
    let hop = (sample_rate as usize * 10 / 1000).max(1);
    if source.is_empty() {
        return Vec::new();
    }
    let mut curve = Vec::with_capacity(source.len().div_ceil(hop));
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

/// 区间 `[start_s, end_s]` 内的成分分段（输入秒）：持续超过
fn gap_segments(
    rms: &[f32],
    sample_rate: u32,
    start_s: f64,
    end_s: f64,
    silence_db: f64,
) -> Vec<(f64, f64, GapKind)> {
    if end_s <= start_s {
        return Vec::new();
    }
    let hop = (sample_rate as usize * 10 / 1000).max(1);
    let hop_s = hop as f64 / sample_rate as f64;
    let threshold = libm::powf(10.0, (silence_db / 20.0) as f32);
    let start_idx = ((start_s * sample_rate as f64) as usize / hop).min(rms.len());
    let end_idx = ((end_s * sample_rate as f64) as usize / hop).min(rms.len());
    let min_run = (SILENCE_MIN_S / hop_s).ceil() as usize;
    let mut segments: Vec<(f64, f64, GapKind)> = Vec::new();
    let mut cursor = start_s;
    let mut idx = start_idx;
    while idx < end_idx {
        if rms[idx] < threshold {
            let run_start = idx;
            while idx < end_idx && rms[idx] < threshold {
                idx += 1;
            }
            let run_len = idx - run_start;
            if run_len >= min_run {
                let seg_start = run_start as f64 * hop_s;
                let seg_end = idx as f64 * hop_s;
                let seg_start = seg_start.max(cursor);
                if seg_start > cursor {
                    segments.push((cursor, seg_start, GapKind::Breath));
                }
                segments.push((seg_start, seg_end.min(end_s), GapKind::Silence));
                cursor = seg_end.min(end_s);
            }
        } else {
            idx += 1;
        }
    }
    if cursor < end_s {
        segments.push((cursor, end_s, GapKind::Breath));
    }
    segments
}

/// 构造行 timemap。
pub fn build_timemap(
    source: &[f32],
    sample_rate: u32,
    syllables: &[SyllableIn],
    targets: &[SyllableTarget],
    out_end_s: f64,
    tail_in_end: f64,
    options: TimemapOptions,
) -> TimemapBuild {
    assert!(!syllables.is_empty(), "need at least one syllable");
    assert_eq!(
        syllables.len(),
        targets.len(),
        "syllables and targets must match"
    );
    let rms = rms_curve(source, sample_rate);
    let mut knots: Vec<(f64, f64)> = Vec::new();
    let mut intervals: Vec<BuiltInterval> = Vec::new();
    let mut clamps: Vec<ClampEvent> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    let push_knot =
        |out_s: f64, in_s: f64, knots: &mut Vec<(f64, f64)>, warnings: &mut Vec<String>| {
            if let Some(last) = knots.last()
                && out_s <= last.0
            {
                warnings.push(format!(
                    "knot skipped: out {out_s:.4} <= last out {:.4} (clamp overflow)",
                    last.0
                ));
                return;
            }
            knots.push((out_s, in_s));
        };

    let push_knot_silent = |out_s: f64, in_s: f64, knots: &mut Vec<(f64, f64)>| {
        if let Some(last) = knots.last()
            && out_s <= last.0
        {
            return;
        }
        knots.push((out_s, in_s));
    };

    for (i, (syllable, target)) in syllables.iter().zip(targets.iter()).enumerate() {
        let target_pre = target.vop_s - (syllable.vop_s - syllable.pre_s);
        let lock_start_out = target_pre - LOCK_PRE_S;
        let lock_end_out = target.vop_s + LOCK_VOP_S;
        let lock_start_in = syllable.pre_s - LOCK_PRE_S;
        let lock_end_in = syllable.vop_s + LOCK_VOP_S;
        push_knot(lock_start_out, lock_start_in, &mut knots, &mut warnings);
        push_knot(lock_end_out, lock_end_in, &mut knots, &mut warnings);
        intervals.push(BuiltInterval {
            is_voiced_core: false,
            out_start: lock_start_out,
            out_end: lock_end_out,
            rate: 1.0,
            rate_clamped: 1.0,
        });

        let core_out_start = lock_end_out;
        let (next_lock_start_out, next_lock_start_in, gap_in_end) = if i + 1 < syllables.len() {
            let next = &syllables[i + 1];
            let next_target = &targets[i + 1];
            let next_target_pre = next_target.vop_s - (next.vop_s - next.pre_s);
            (
                next_target_pre - LOCK_PRE_S,
                next.pre_s - LOCK_PRE_S,
                next.pre_s - LOCK_PRE_S,
            )
        } else {
            (out_end_s, tail_in_end, tail_in_end)
        };
        let core_out_end = next_lock_start_out;
        let core_in_start = lock_end_in;
        let release_in_end = if syllable.off_s > gap_in_end {
            warnings.push(format!(
                "syllable {i}: off {:.4} clamped to gap end {:.4} (legato overlap)",
                syllable.off_s, gap_in_end
            ));
            gap_in_end
        } else {
            syllable.off_s
        };
        let core_in_end = (syllable.off_s - LOCK_RELEASE_S)
            .max(core_in_start)
            .min(release_in_end);
        let core_src = (core_in_end - core_in_start).max(0.0);

        let avail = (core_out_end - core_out_start).max(0.0);
        let release_tgt = LOCK_RELEASE_S.min(avail);
        let gap_segs = gap_segments(
            &rms,
            sample_rate,
            release_in_end,
            gap_in_end,
            options.silence_db,
        );
        let breath_src: f64 = gap_segs
            .iter()
            .filter(|seg| seg.2 == GapKind::Breath)
            .map(|seg| seg.1 - seg.0)
            .sum();
        let silence_src: f64 = gap_segs
            .iter()
            .filter(|seg| seg.2 == GapKind::Silence)
            .map(|seg| seg.1 - seg.0)
            .sum();

        let need = (avail - release_tgt).max(0.0);
        let mut core_tgt;
        let mut breath_tgt = breath_src;
        let silence_tgt;
        let is_last = i + 1 == syllables.len();
        if is_last {
            if need >= core_src {
                if silence_src > 0.0 {
                    core_tgt = core_src;
                    breath_tgt = 0.0;
                    silence_tgt = need - core_src;
                } else {
                    core_tgt = need;
                    breath_tgt = 0.0;
                    silence_tgt = 0.0;
                }
            } else if need >= core_src * options.core_clamp.0 {
                breath_tgt = 0.0;
                silence_tgt = 0.0;
                core_tgt = need;
            } else {
                breath_tgt = 0.0;
                silence_tgt = 0.0;
                core_tgt = core_src * options.core_clamp.0;
                if core_src > 0.0 {
                    clamps.push(ClampEvent {
                        out_s: core_out_start,
                        requested_rate: need / core_src,
                        clamped_rate: options.core_clamp.0,
                    });
                }
                if need < core_tgt {
                    warnings.push(format!(
                        "syllable {i}: tail gap too tight, need {need:.3}s < core min"
                    ));
                }
            }
        } else if silence_src > 0.0 && need >= breath_src + core_src {
            core_tgt = core_src;
            silence_tgt = need - breath_src - core_src;
        } else if need >= breath_src + core_src * options.core_clamp.0 {
            silence_tgt = 0.0;
            core_tgt = need - breath_src;
        } else {
            core_tgt = core_src * options.core_clamp.0;
            breath_tgt = breath_src * options.breath_range.0;
            silence_tgt = 0.0;
            if core_src > 0.0 {
                clamps.push(ClampEvent {
                    out_s: core_out_start,
                    requested_rate: (need - breath_src).max(0.0) / core_src,
                    clamped_rate: options.core_clamp.0,
                });
            }
            if need < core_tgt + breath_tgt {
                warnings.push(format!(
                    "syllable {i}: gap too tight, need {need:.3}s < core min + breath min"
                ));
            }
        }
        if core_src <= 0.0 {
            if core_tgt > 0.0 {
                warnings.push(format!(
                    "syllable {i}: zero-length core, core output dropped"
                ));
            }
            core_tgt = 0.0;
        }
        let required_rate = if core_src > 0.0 {
            core_tgt / core_src
        } else {
            1.0
        };
        let mut clamped_rate = required_rate;
        if core_src > 0.0 {
            if required_rate < options.core_clamp.0 {
                clamped_rate = options.core_clamp.0;
            } else if required_rate > options.core_clamp.1 {
                clamped_rate = options.core_clamp.1;
            }
            if (clamped_rate - required_rate).abs() > 1e-9 {
                clamps.push(ClampEvent {
                    out_s: core_out_start,
                    requested_rate: required_rate,
                    clamped_rate,
                });
                core_tgt = core_src * clamped_rate;
            }
        }
        let core_out_end_actual = core_out_start + core_tgt;
        let release_out_end = core_out_end_actual + release_tgt;
        intervals.push(BuiltInterval {
            is_voiced_core: true,
            out_start: core_out_start,
            out_end: core_out_end_actual,
            rate: required_rate,
            rate_clamped: clamped_rate,
        });
        push_knot(core_out_end_actual, core_in_end, &mut knots, &mut warnings);
        push_knot(release_out_end, release_in_end, &mut knots, &mut warnings);
        intervals.push(BuiltInterval {
            is_voiced_core: false,
            out_start: core_out_end_actual,
            out_end: release_out_end,
            rate: 1.0,
            rate_clamped: 1.0,
        });

        let gap_out_end = next_lock_start_out;
        let mut out_cursor = release_out_end;
        let mut in_cursor: f64;
        let seg_count = gap_segs.len();
        for (idx, (seg_start, seg_end, kind)) in gap_segs.iter().enumerate() {
            let seg_in_len = seg_end - seg_start;
            let last = idx + 1 == seg_count;
            let seg_out_len = if last {
                (gap_out_end - out_cursor).max(0.0)
            } else if *kind == GapKind::Breath {
                if breath_src > 0.0 {
                    seg_in_len * breath_tgt / breath_src
                } else {
                    seg_in_len
                }
            } else if silence_src > 0.0 {
                seg_in_len * silence_tgt / silence_src
            } else {
                seg_in_len
            };
            out_cursor += seg_out_len;
            in_cursor = *seg_end;
            intervals.push(BuiltInterval {
                is_voiced_core: false,
                out_start: out_cursor - seg_out_len,
                out_end: out_cursor,
                rate: if seg_in_len > 0.0 {
                    seg_out_len / seg_in_len
                } else {
                    1.0
                },
                rate_clamped: if seg_in_len > 0.0 {
                    seg_out_len / seg_in_len
                } else {
                    1.0
                },
            });
            if !last {
                push_knot_silent(out_cursor, in_cursor, &mut knots);
            }
        }
        push_knot(gap_out_end, next_lock_start_in, &mut knots, &mut warnings);
    }

    TimemapBuild {
        map: PiecewiseTimeMap::new(knots),
        intervals,
        clamps,
        warnings,
    }
}

/// Pilot 实测的延迟对齐丢弃量（采样，48 kHz 突发峰值法，见 ADR-0067）。
pub fn default_align_drop(config: StretchConfig, sample_rate: u32) -> usize {
    match config {
        StretchConfig::Custom2400_480 => 1500,
        StretchConfig::PresetDefault => ((4860_u64 * u64::from(sample_rate)) / 48_000) as usize,
    }
}

/// 渲染报告：钳制事件全部可观测。
#[derive(Debug, Clone, Default)]
pub struct RenderReport {
    /// 块级输入步长钳制次数（0 表示映射全程在 `[1, 960]` 内）。
    pub step_clamps: usize,
    /// 被钳制的块（输出块起点采样，需求步长，钳制后步长），最多前 32 条。
    pub step_clamp_details: Vec<(usize, usize, usize)>,
    /// 实际输出长度（采样）。
    pub out_len: usize,
}

/// 单实例连续流式渲染。
pub fn render_continuous_timemap(
    source: &[f32],
    sample_rate: u32,
    map: &PiecewiseTimeMap,
    target_len: usize,
    config: StretchConfig,
    align_drop: Option<usize>,
) -> (Vec<f32>, RenderReport) {
    render_continuous_timemap_with_seed(
        source,
        sample_rate,
        map,
        target_len,
        config,
        align_drop,
        STRETCH_SEED,
    )
}

/// 与 [`render_continuous_timemap`] 相同，但拉伸实例用调用方给定的 `seed`
pub fn render_continuous_timemap_with_seed(
    source: &[f32],
    sample_rate: u32,
    map: &PiecewiseTimeMap,
    target_len: usize,
    config: StretchConfig,
    align_drop: Option<usize>,
    seed: i64,
) -> (Vec<f32>, RenderReport) {
    let mut stretch = match config {
        StretchConfig::Custom2400_480 => Stretch::new_seeded(1, 2400, 480, seed),
        StretchConfig::PresetDefault => Stretch::preset_default_seeded(1, sample_rate, seed),
    };
    let drop = align_drop.unwrap_or_else(|| default_align_drop(config, sample_rate));
    let total = target_len + drop;
    let mut out_all: Vec<f32> = Vec::with_capacity(total);
    let mut report = RenderReport::default();
    let mut in_cursor = (map.map(0.0) * sample_rate as f64).round() as i64;
    let mut out_cursor = 0usize;
    let mut input: Vec<f32> = Vec::with_capacity(OUT_CHUNK * MAX_STEP_MULTIPLIER);
    let mut output = vec![0.0_f32; OUT_CHUNK];
    let src_len = source.len() as i64;
    while out_cursor < total {
        let chunk = OUT_CHUNK.min(total - out_cursor);
        let out_end_s = (out_cursor + chunk) as f64 / sample_rate as f64;
        let in_next_sample = (map.map(out_end_s) * sample_rate as f64).round() as i64;
        let raw_step = in_next_sample - in_cursor;
        let mut step = raw_step;
        if raw_step <= 0 {
            if report.step_clamp_details.len() < 32 {
                report.step_clamp_details.push((out_cursor, 0, MIN_STEP));
            }
            report.step_clamps += 1;
            input.clear();
            input.resize(MIN_STEP, 0.0);
        } else {
            if step < MIN_STEP as i64 {
                if report.step_clamp_details.len() < 32 {
                    report
                        .step_clamp_details
                        .push((out_cursor, step.max(0) as usize, MIN_STEP));
                }
                report.step_clamps += 1;
                step = MIN_STEP as i64;
            } else if step > (OUT_CHUNK * MAX_STEP_MULTIPLIER) as i64 {
                if report.step_clamp_details.len() < 32 {
                    report.step_clamp_details.push((
                        out_cursor,
                        step as usize,
                        OUT_CHUNK * MAX_STEP_MULTIPLIER,
                    ));
                }
                report.step_clamps += 1;
                step = (OUT_CHUNK * MAX_STEP_MULTIPLIER) as i64;
            }
            let step = step as usize;
            let in_start = in_cursor;
            input.clear();
            input.resize(step, 0.0);
            let in_end = in_start + step as i64;
            if in_start < src_len && in_end > 0 {
                let copy_src_start = in_start.max(0) as usize;
                let copy_src_end = in_end.min(src_len) as usize;
                let copy_dst_start = (copy_src_start as i64 - in_start) as usize;
                let copy_len = copy_src_end - copy_src_start;
                input[copy_dst_start..copy_dst_start + copy_len]
                    .copy_from_slice(&source[copy_src_start..copy_src_end]);
            }
        }
        let out_slice = &mut output[..chunk];
        out_slice.fill(0.0);
        stretch.process(&input, &mut *out_slice);
        out_all.extend_from_slice(out_slice);
        in_cursor = in_next_sample;
        out_cursor += chunk;
    }
    let rendered = if drop == 0 {
        out_all.resize(target_len, 0.0);
        out_all
    } else {
        let start = drop.min(out_all.len());
        let end = (drop + target_len).min(out_all.len());
        let mut rendered = out_all[start..end].to_vec();
        rendered.resize(target_len, 0.0);
        rendered
    };
    let mut rendered = rendered;
    limit_overshoot_mono(&mut rendered, sample_rate);
    report.out_len = rendered.len();
    (rendered, report)
}

/// 离线前瞻峰值安全上限（−0.1 dBFS）：仅当相移色散导致局部峰值超过上限时启动，
/// 未超限时逐位直通；通过反向平滑起音（1.5 ms）+ 正向指数释放（50 ms）避免削波与咔哒。
fn limit_overshoot_mono(samples: &mut [f32], sample_rate: u32) {
    const CEILING: f32 = 0.988_553_1; // -0.1 dBFS
    if samples.is_empty() {
        return;
    }
    let mut peak = 0.0_f32;
    for &s in samples.iter() {
        if s.is_finite() {
            peak = peak.max(s.abs());
        }
    }
    if peak <= CEILING {
        return;
    }
    let sr = f32::from(sample_rate.max(1) as u16)
        .max(sample_rate as f32)
        .max(1.0);
    let attack_frames = (0.0015 * sr).max(1.0);
    let attack_step = 1.0 / attack_frames;
    let release_coeff = 1.0 - libm::expf(-1.0 / (0.050 * sr).max(1.0));
    let n = samples.len();
    let mut gain = vec![1.0_f32; n];
    for (g, &s) in gain.iter_mut().zip(samples.iter()) {
        let a = if s.is_finite() { s.abs() } else { 0.0 };
        if a > CEILING {
            *g = CEILING / a;
        }
    }
    for i in (0..n.saturating_sub(1)).rev() {
        let ramped = (gain[i + 1] + attack_step).min(1.0);
        if ramped < gain[i] {
            gain[i] = ramped;
        }
    }
    for i in 1..n {
        let released = gain[i - 1] + (1.0 - gain[i - 1]) * release_coeff;
        if released < gain[i] {
            gain[i] = released;
        }
    }
    for (s, g) in samples.iter_mut().zip(gain.iter()) {
        if s.is_finite() {
            *s *= *g;
        }
    }
}

/// 门检 verdict（专家 Q11/Q15）。
#[derive(Debug, Clone, PartialEq)]
pub struct GateVerdict {
    /// 是否通过全部阈值。
    pub pass: bool,
    /// 行级纯歌词跨度比（score 歌词跨度 / sung 歌词跨度；>1 表示需拉长）。
    pub line_ratio: f64,
    /// 浊音核区间中落在 `[0.70, 1.40]` 内的比例。
    pub in_range_fraction: f64,
    /// 超出 `[0.55, 1.80]` 的浊音核区间数（任一即触发重抽）。
    pub out_of_hard_count: usize,
    /// 失败原因（空表示通过）。
    pub failures: Vec<String>,
}

/// 门检：行级跨度比 + 浊音核区间速率分布。
pub fn gate_verdict(line_ratio: f64, core_rates: &[f64]) -> GateVerdict {
    let mut failures = Vec::new();
    if !(0.80..=1.25).contains(&line_ratio) {
        failures.push(format!("line ratio {line_ratio:.3} outside [0.80, 1.25]"));
    }
    let in_range = core_rates
        .iter()
        .filter(|rate| (0.70..=1.40).contains(*rate))
        .count();
    let fraction = if core_rates.is_empty() {
        1.0
    } else {
        in_range as f64 / core_rates.len() as f64
    };
    if fraction < 0.90 {
        failures.push(format!(
            "only {fraction:.3} of voiced cores in [0.70, 1.40], need >= 0.90"
        ));
    }
    let out_of_hard = core_rates
        .iter()
        .filter(|rate| !(0.55..=1.80).contains(*rate))
        .count();
    if out_of_hard > 0 {
        failures.push(format!("{out_of_hard} voiced cores outside [0.55, 1.80]"));
    }
    GateVerdict {
        pass: failures.is_empty(),
        line_ratio,
        in_range_fraction: fraction,
        out_of_hard_count: out_of_hard,
        failures,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_overshoot_mono_passthrough_and_caps_peaks() {
        let mut quiet = vec![0.25_f32, -0.5, 0.75, -0.9, 0.0];
        let orig = quiet.clone();
        limit_overshoot_mono(&mut quiet, 48_000);
        assert_eq!(
            quiet, orig,
            "signals below ceiling must pass through bit-exact"
        );

        let mut hot = vec![0.0_f32; 4800];
        for (i, s) in hot.iter_mut().enumerate() {
            let phase = std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0;
            *s = 1.85 * phase.sin();
        }
        limit_overshoot_mono(&mut hot, 48_000);
        let peak = hot.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        assert!(
            peak <= 0.99,
            "overshoot must be capped below -0.1 dBFS, got {peak}"
        );
        assert!(
            peak > 0.85,
            "limiting must preserve headroom without crushing level"
        );
    }
}
