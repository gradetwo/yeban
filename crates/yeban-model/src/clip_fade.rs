//! 音频摆放的淡入淡出窗口（T-FIX-374）。

use std::sync::Arc;

/// 一条摆放的**绝对帧**淡入淡出窗口。
#[derive(Clone, Debug, PartialEq)]
pub struct ClipFadeWindow {
    /// 淡入起点（含）。
    pub fade_in_start: u64,
    /// 淡入终点（不含）；与起点相同 ⇒ 没有淡入。
    pub fade_in_end: u64,
    /// 淡出起点（含）。
    pub fade_out_start: u64,
    /// 淡出终点（不含）；与起点相同 ⇒ 没有淡出。
    pub fade_out_end: u64,
    /// 这条淡出是否**收尾到静音**（T-FIX-441）：显式 fade-out 落在摆放自己的
    pub fade_out_closes_to_silence: bool,
    /// 三条及以上同时交叉淡化时的共享归一化表；两条重叠时为 `None`。
    normalization: Option<Arc<ClipFadeNormalization>>,
}

impl ClipFadeWindow {
    /// 是否一个 fade 都没有（渲染器据此整段跳过乘法）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.fade_in_start == self.fade_in_end && self.fade_out_start == self.fade_out_end
    }

    /// `[from, to)` 区间内本窗口是否恒为 `1.0`（无淡入/淡出重叠且无三重归一化）。
    #[must_use]
    pub const fn is_unity_on(&self, from: u64, to: u64) -> bool {
        if self.normalization.is_some() {
            return false;
        }
        let overlaps_in = self.fade_in_end > self.fade_in_start
            && from < self.fade_in_end
            && to > self.fade_in_start;
        let overlaps_out = self.fade_out_end > self.fade_out_start
            && from < self.fade_out_end
            && to > self.fade_out_start;
        !overlaps_in && !overlaps_out
    }

    /// 某一**绝对帧**上的等功率增益（0..=1）。
    #[must_use]
    pub fn gain_at(&self, frame: u64) -> f32 {
        let raw = self.raw_gain_at(frame);
        match &self.normalization {
            Some(normalization) => raw * normalization.scale_at(frame),
            None => raw,
        }
    }

    /// 未归一化的等功率增益；`gain_at` 的唯一曲线实现。
    fn raw_gain_at(&self, frame: u64) -> f32 {
        let mut gain = 1.0_f32;
        let in_len = self.fade_in_end.saturating_sub(self.fade_in_start);
        if in_len > 0 && frame >= self.fade_in_start && frame < self.fade_in_end {
            let elapsed = frame.saturating_sub(self.fade_in_start);
            let t = (elapsed as f32 / in_len as f32).clamp(0.0, 1.0);
            gain *= t.sqrt();
        }
        let out_len = self.fade_out_end.saturating_sub(self.fade_out_start);
        if out_len > 0 && frame >= self.fade_out_start && frame < self.fade_out_end {
            let t = if self.fade_out_closes_to_silence {
                let last = self.fade_out_end.saturating_sub(1);
                let span = out_len.saturating_sub(1);
                if span == 0 {
                    0.0
                } else {
                    (last.saturating_sub(frame) as f32 / span as f32).clamp(0.0, 1.0)
                }
            } else {
                let remaining = self.fade_out_end.saturating_sub(frame);
                (remaining as f32 / out_len as f32).clamp(0.0, 1.0)
            };
            gain *= t.sqrt();
        }
        gain
    }
}

/// 参与自动交叉淡化规划的一条摆放（帧区间 + 显式 fade 帧数）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipFadeInterval {
    /// 摆放起始帧（含）。
    pub start: u64,
    /// 摆放结束帧（不含）。
    pub end: u64,
    /// 显式淡入帧数（0 ⇒ 无）。
    pub fade_in_frames: u64,
    /// 显式淡出帧数（0 ⇒ 无）。
    pub fade_out_frames: u64,
    /// 这条摆放是否**显式**配置过 fade（`Some`，含 0 不算）。
    pub explicit: bool,
}

/// 增益平方的多项式（`c0 + c1*f + c2*f²`）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct GainSquaredPoly {
    c0: f64,
    c1: f64,
    c2: f64,
}

impl GainSquaredPoly {
    const ZERO: Self = Self {
        c0: 0.0,
        c1: 0.0,
        c2: 0.0,
    };
    const ONE: Self = Self {
        c0: 1.0,
        c1: 0.0,
        c2: 0.0,
    };

    fn add(self, other: Self) -> Self {
        Self {
            c0: self.c0 + other.c0,
            c1: self.c1 + other.c1,
            c2: self.c2 + other.c2,
        }
    }

    fn mul(self, other: Self) -> Self {
        Self {
            c0: self.c0 * other.c0,
            c1: self.c0 * other.c1 + self.c1 * other.c0,
            c2: self.c1 * other.c1,
        }
    }

    fn at(self, frame: u64) -> f64 {
        let f = frame as f64;
        self.c0 + self.c1 * f + self.c2 * f * f
    }
}

/// 一段重叠区间内所有**同时活跃**窗口的 `sum(gain²)` 多项式。
#[derive(Clone, Copy, Debug, PartialEq)]
struct NormSegment {
    start: u64,
    end: u64,
    sum_squared: GainSquaredPoly,
}

/// 三重及以上重叠的共享归一化表。
#[derive(Clone, Debug, PartialEq)]
struct ClipFadeNormalization {
    segments: Vec<NormSegment>,
}

impl ClipFadeNormalization {
    /// 只在任一段有三条及以上同时活跃时返回 `Some`。
    fn new(intervals: &[ClipFadeInterval], windows: &[ClipFadeWindow]) -> Option<Self> {
        let mut boundaries = Vec::with_capacity(intervals.len() * 2 + windows.len() * 4);
        for interval in intervals {
            boundaries.push(interval.start);
            boundaries.push(interval.end);
        }
        for window in windows {
            if window.fade_in_end > window.fade_in_start {
                boundaries.push(window.fade_in_start);
                boundaries.push(window.fade_in_end);
            }
            if window.fade_out_end > window.fade_out_start {
                boundaries.push(window.fade_out_start);
                boundaries.push(window.fade_out_end);
            }
        }
        boundaries.sort_unstable();
        boundaries.dedup();
        let mut segments = Vec::new();
        let mut has_three = false;
        for pair in boundaries.windows(2) {
            let start = pair[0];
            let end = pair[1];
            if start >= end {
                continue;
            }
            let mut count = 0usize;
            let mut sum_squared = GainSquaredPoly::ZERO;
            for (interval, window) in intervals.iter().zip(windows) {
                if interval.start <= start && start < interval.end {
                    count += 1;
                    sum_squared = sum_squared.add(raw_gain_squared_poly(window, start));
                }
            }
            if count >= 3 {
                has_three = true;
            }
            if count > 0 {
                segments.push(NormSegment {
                    start,
                    end,
                    sum_squared,
                });
            }
        }
        if has_three {
            Some(Self { segments })
        } else {
            None
        }
    }

    fn scale_at(&self, frame: u64) -> f32 {
        let index = self
            .segments
            .partition_point(|segment| segment.start <= frame);
        if index == 0 {
            return 1.0;
        }
        let segment = &self.segments[index - 1];
        if frame >= segment.end {
            return 1.0;
        }
        let sum_squared = segment.sum_squared.at(frame);
        if sum_squared.is_finite() && sum_squared > 0.0 {
            (1.0 / sum_squared.sqrt()) as f32
        } else {
            1.0
        }
    }
}

/// 一个窗口在 `frame` 处的**平方增益**多项式。
fn raw_gain_squared_poly(window: &ClipFadeWindow, frame: u64) -> GainSquaredPoly {
    let in_len = window.fade_in_end.saturating_sub(window.fade_in_start);
    let in_active = in_len > 0 && frame >= window.fade_in_start && frame < window.fade_in_end;
    let in_poly = if in_active {
        let len = in_len as f64;
        GainSquaredPoly {
            c0: -(window.fade_in_start as f64) / len,
            c1: 1.0 / len,
            c2: 0.0,
        }
    } else {
        GainSquaredPoly::ONE
    };

    let out_len = window.fade_out_end.saturating_sub(window.fade_out_start);
    let out_active = out_len > 0 && frame >= window.fade_out_start && frame < window.fade_out_end;
    let out_poly = if !out_active {
        GainSquaredPoly::ONE
    } else if window.fade_out_closes_to_silence {
        let last = window.fade_out_end.saturating_sub(1);
        let span = out_len.saturating_sub(1);
        if span == 0 {
            GainSquaredPoly::ZERO
        } else {
            let span = span as f64;
            GainSquaredPoly {
                c0: last as f64 / span,
                c1: -1.0 / span,
                c2: 0.0,
            }
        }
    } else {
        let len = out_len as f64;
        GainSquaredPoly {
            c0: window.fade_out_end as f64 / len,
            c1: -1.0 / len,
            c2: 0.0,
        }
    };

    if in_active && out_active {
        in_poly.mul(out_poly)
    } else if in_active {
        in_poly
    } else if out_active {
        out_poly
    } else {
        GainSquaredPoly::ONE
    }
}

/// 由摆放的帧区间生成逐摆放的 fade 窗口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContainmentOverlap {
    /// 外侧摆放的下标（整段包住内层的那一条）。
    pub outer: usize,
    /// 内侧摆放的下标（整段落在外层、且先结束的那一条）。
    pub inner: usize,
    /// 重叠区起点（帧，含）；包含式重叠里就是内层的起点。
    pub start: u64,
    /// 重叠区终点（帧，不含）；包含式重叠里就是内层的终点。
    pub end: u64,
}

impl ContainmentOverlap {
    /// 面向用户的"无 XF"提示。UI/回执不得再自行改写成别的口径。
    #[must_use]
    pub fn no_crossfade_notice(&self) -> String {
        format!(
            "无 XF：包含式重叠 [{}..{}) 的内层整段落在外层里且先结束，不做自动交叉淡化；\
             内层结束处是硬切。需要压外层请用 duck 包络/音量自动化，不要用等功率交叉淡化窗口冒充。",
            self.start, self.end
        )
    }
}

/// [`plan_fade_windows`] 的规划结果：逐摆放窗口 ＋ 被显式跳过的包含式重叠。
#[derive(Clone, Debug, PartialEq)]
pub struct FadePlan {
    windows: Vec<ClipFadeWindow>,
    containment_overlaps: Vec<ContainmentOverlap>,
}

impl FadePlan {
    /// 逐摆放的 fade 窗口（与传入区间同序同长）。
    #[must_use]
    pub fn windows(&self) -> &[ClipFadeWindow] {
        &self.windows
    }

    /// 被规划器显式跳过、因而没有自动交叉淡化的包含式重叠。
    #[must_use]
    pub fn containment_overlaps(&self) -> &[ContainmentOverlap] {
        &self.containment_overlaps
    }
}

/// 由摆放的帧区间生成逐摆放的 fade 窗口，并交出被跳过的包含式重叠。
#[must_use]
pub fn plan_fade_windows(intervals: &[ClipFadeInterval]) -> FadePlan {
    let mut windows: Vec<ClipFadeWindow> = intervals
        .iter()
        .map(|interval| {
            let fade_in_end = if interval.fade_in_frames == 0 {
                interval.start
            } else {
                interval.start.saturating_add(interval.fade_in_frames)
            };
            let fade_out_start = if interval.fade_out_frames == 0 {
                interval.end
            } else {
                interval.end.saturating_sub(interval.fade_out_frames)
            };
            ClipFadeWindow {
                fade_in_start: interval.start,
                fade_in_end,
                fade_out_start,
                fade_out_end: interval.end,
                fade_out_closes_to_silence: interval.fade_out_frames > 0,
                normalization: None,
            }
        })
        .collect();
    let mut containment_overlaps = Vec::new();
    if !intervals.iter().any(|interval| interval.explicit) {
        return FadePlan {
            windows,
            containment_overlaps,
        };
    }
    for i in 0..intervals.len() {
        for j in (i + 1)..intervals.len() {
            let left = intervals[i];
            let right = intervals[j];
            if right.start >= left.end {
                break;
            }
            let overlap_start = left.start.max(right.start);
            let overlap_end = left.end.min(right.end);
            if overlap_start >= overlap_end {
                continue;
            }
            let left_contains_right = left.start <= right.start && right.end < left.end;
            let right_contains_left = right.start <= left.start && left.end < right.end;
            if left_contains_right || right_contains_left {
                let (outer, inner) = if left_contains_right { (i, j) } else { (j, i) };
                containment_overlaps.push(ContainmentOverlap {
                    outer,
                    inner,
                    start: overlap_start,
                    end: overlap_end,
                });
                continue;
            }
            windows[i].fade_out_start = windows[i].fade_out_start.min(overlap_start);
            windows[i].fade_out_end = windows[i].fade_out_end.max(overlap_end);
            windows[j].fade_in_start = windows[j].fade_in_start.min(overlap_start);
            windows[j].fade_in_end = windows[j].fade_in_end.max(overlap_end);
        }
    }
    if let Some(normalization) = ClipFadeNormalization::new(intervals, &windows) {
        let normalization = Arc::new(normalization);
        for window in &mut windows {
            window.normalization = Some(Arc::clone(&normalization));
        }
    }
    FadePlan {
        windows,
        containment_overlaps,
    }
}
