//! `[ADR-0010 D5]` 片段循环展开的**唯一**实现：纯整数、零 I/O。

use crate::project::ClipPlacement;

/// 单个消费面一次循环展开允许物化的副本数上限（内存安全阈值）。
pub const MAX_MATERIALIZED_NOTE_COPIES: usize = 65_536;

/// 一个摆放的循环展开计划（`[ADR-0010 D2]`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoopRepeat {
    /// 循环区间起点（摆放相对 tick）。
    pub start_tick: u64,
    /// 循环区间终点（摆放相对 tick，**不含**）。
    pub end_tick: u64,
    /// 循环周期（tick）= `end_tick - start_tick`。
    pub period_ticks: u64,
    /// 铺满摆放所需的遍数 `ceil((duration_ticks - start_tick) / period_ticks)`。
    pub iterations: u64,
}

impl ClipPlacement {
    /// 由摆放算出循环展开计划；`None` = 单遍播放（逐位等于不循环）。
    #[must_use]
    pub fn loop_repeat(&self) -> Option<LoopRepeat> {
        let loop_config = self.loop_config;
        if !loop_config.enabled {
            return None;
        }
        let start_tick = loop_config.start_tick;
        let end_tick = loop_config.end_tick;
        if end_tick <= start_tick {
            return None;
        }
        if end_tick >= self.duration_ticks {
            return None;
        }
        let period_ticks = end_tick - start_tick;
        let remaining = self.duration_ticks.saturating_sub(start_tick);
        let iterations = remaining.div_ceil(period_ticks).max(1);
        Some(LoopRepeat {
            start_tick,
            end_tick,
            period_ticks,
            iterations,
        })
    }

    /// 一个 MIDI 音符在一个摆放里要排的**每一遍** `(起点 tick, 时值 tick)`。
    #[must_use]
    pub fn note_copies(&self, note_start: u64, note_duration: u64) -> Vec<(u64, u64)> {
        self.note_copies_limited(note_start, note_duration, usize::MAX)
            .copies
    }

    /// 与 [`Self::note_copies`] 同一张 tick 表，但**最多物化 `max_copies` 份**。
    #[must_use]
    pub fn note_copies_limited(
        &self,
        note_start: u64,
        note_duration: u64,
        max_copies: usize,
    ) -> NoteCopyBatch {
        // 摆放窗口裁剪（T-FIX-2020261）：音符起点落在摆放窗口之外即不可闻，
        // 不产生副本——否则共享 clip 的每个短窗口摆放都会把整 clip 音符
        // 复制一遍（导出往返按摆放数膨胀）。`duration_ticks == 0` 是既有
        // 「无界摆放」约定，不裁剪。
        if self.duration_ticks > 0 && note_start >= self.duration_ticks {
            return NoteCopyBatch {
                copies: Vec::new(),
                omitted: 0,
            };
        }
        let single = |omitted: u64| NoteCopyBatch {
            copies: if max_copies == 0 {
                Vec::new()
            } else {
                vec![(note_start, note_duration)]
            },
            omitted,
        };
        let repeat = some_or_return!(self.loop_repeat(), single(u64::from(max_copies == 0)));
        if note_start < repeat.start_tick {
            return single(u64::from(max_copies == 0));
        }
        if note_start >= repeat.end_tick {
            return NoteCopyBatch {
                copies: Vec::new(),
                omitted: 0,
            };
        }
        let clipped = note_duration.min(repeat.end_tick - note_start);
        if clipped == 0 || note_start >= self.duration_ticks {
            return NoteCopyBatch {
                copies: Vec::new(),
                omitted: 0,
            };
        }
        let total = (self.duration_ticks - note_start).div_ceil(repeat.period_ticks);
        let materialized = usize::try_from(total).unwrap_or(usize::MAX).min(max_copies);
        let omitted = total.saturating_sub(u64::try_from(materialized).unwrap_or(u64::MAX));
        let mut copies = Vec::with_capacity(materialized);
        for iteration in 0..materialized {
            #[allow(clippy::cast_possible_truncation)]
            let iteration = iteration as u64;
            let start = note_start.saturating_add(iteration.saturating_mul(repeat.period_ticks));
            let duration = clipped.min(self.duration_ticks - start);
            if duration > 0 {
                copies.push((start, duration));
            }
        }
        NoteCopyBatch { copies, omitted }
    }

    /// 与 [`Self::note_copies_limited`] 同窗口/循环规则的有效副本总数（O(1)，不物化）。
    #[must_use]
    pub fn note_copy_count(&self, note_start: u64, note_duration: u64) -> u64 {
        if self.duration_ticks > 0 && note_start >= self.duration_ticks {
            return 0;
        }
        let Some(repeat) = self.loop_repeat() else {
            return 1;
        };
        if note_start < repeat.start_tick {
            return 1;
        }
        if note_start >= repeat.end_tick {
            return 0;
        }
        let clipped = note_duration.min(repeat.end_tick - note_start);
        if clipped == 0 || note_start >= self.duration_ticks {
            return 0;
        }
        (self.duration_ticks - note_start).div_ceil(repeat.period_ticks)
    }

    /// 与 [`Self::note_copies_limited`] 逐位同语义，但零堆分配回调每一份 `(起点 tick, 时值 tick)`，
    /// 返回 `(已回调有效副本数, 被省略的有效副本数)`。
    pub fn for_each_note_copy_limited(
        &self,
        note_start: u64,
        note_duration: u64,
        max_copies: usize,
        mut visit: impl FnMut(u64, u64),
    ) -> (u64, u64) {
        // 与 `note_copies_limited` 同一窗口裁剪（T-FIX-2020261）。
        if self.duration_ticks > 0 && note_start >= self.duration_ticks {
            return (0, 0);
        }
        let Some(repeat) = self.loop_repeat() else {
            if max_copies == 0 {
                return (0, 1);
            }
            visit(note_start, note_duration);
            return (1, 0);
        };
        if note_start < repeat.start_tick {
            if max_copies == 0 {
                return (0, 1);
            }
            visit(note_start, note_duration);
            return (1, 0);
        }
        if note_start >= repeat.end_tick {
            return (0, 0);
        }
        let clipped = note_duration.min(repeat.end_tick - note_start);
        if clipped == 0 || note_start >= self.duration_ticks {
            return (0, 0);
        }
        let total = (self.duration_ticks - note_start).div_ceil(repeat.period_ticks);
        let materialized = usize::try_from(total).unwrap_or(usize::MAX).min(max_copies);
        let omitted = total.saturating_sub(u64::try_from(materialized).unwrap_or(u64::MAX));
        let mut emitted = 0u64;
        for iteration in 0..materialized {
            #[allow(clippy::cast_possible_truncation)]
            let iteration = iteration as u64;
            let start = note_start.saturating_add(iteration.saturating_mul(repeat.period_ticks));
            let duration = clipped.min(self.duration_ticks - start);
            if duration > 0 {
                visit(start, duration);
                emitted += 1;
            }
        }
        (emitted, omitted)
    }
}

/// [`ClipPlacement::note_copies_limited`] 的返回值。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteCopyBatch {
    /// 已物化的 `(起点 tick, 时值 tick)` 副本。
    pub copies: Vec<(u64, u64)>,
    /// 被省略的有效副本数（⛔ 不包含 `start >= duration_ticks` 的无效遍）。
    pub omitted: u64,
}
