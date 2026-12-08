//! 时间基准的**纯换算**：音频帧 ↔ tick [MODEL-AST-001]。

use std::collections::BTreeMap;

/// One precomputed segment table for a fixed query parameter set.
#[derive(Clone, Debug)]
struct SegmentPrefix {
    starts: Vec<u64>,
    bpms: Vec<f64>,
    cum: Vec<f64>,
}

/// Lazily built prefix tables, keyed by the query parameters they were built
#[derive(Debug, Default)]
struct PrefixCache {
    frames: Option<(u64, u32, Option<std::sync::Arc<SegmentPrefix>>)>,
    micros: Option<(u64, Option<std::sync::Arc<SegmentPrefix>>)>,
}

/// 分段常速的时间基准（`YebanProjectV1::bpm` ＋ `tempo_map` 的播放投影）。
pub struct TempoMap {
    base_bpm: f64,
    points: BTreeMap<u64, f64>,
    /// Lazily built prefix tables (OPT-07). Derived state only: it is never
    prefix: std::sync::Mutex<PrefixCache>,
}

impl Clone for TempoMap {
    fn clone(&self) -> Self {
        Self {
            base_bpm: self.base_bpm,
            points: self.points.clone(),
            prefix: std::sync::Mutex::new(PrefixCache::default()),
        }
    }
}

impl PartialEq for TempoMap {
    fn eq(&self, other: &Self) -> bool {
        self.base_bpm == other.base_bpm && self.points == other.points
    }
}

impl std::fmt::Debug for TempoMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TempoMap")
            .field("base_bpm", &self.base_bpm)
            .field("points", &self.points)
            .finish()
    }
}

/// 帧数 → tick 跨度时尾部取整的口径。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameToTickRounding {
    /// 四舍五入（0.5 远离零），下界 1。
    Round,
    /// 向上取整，下界 1（保护摆放时值尾部）。
    Ceil,
}

impl TempoMap {
    /// 由基准速度与映射点构造。不校验 —— 病态值在换算时返回 `None`。
    #[must_use]
    pub fn new(base_bpm: f64, points: BTreeMap<u64, f64>) -> Self {
        Self {
            base_bpm,
            points,
            prefix: std::sync::Mutex::new(PrefixCache::default()),
        }
    }

    /// 只有基准速度（空映射）。空表路径与 [`ticks_to_frames`] 逐位相同。
    #[must_use]
    pub fn constant(bpm: f64) -> Self {
        Self {
            base_bpm: bpm,
            points: BTreeMap::new(),
            prefix: std::sync::Mutex::new(PrefixCache::default()),
        }
    }

    /// Build one prefix table over all segments, in segment order.
    fn build_prefix(&self, span: impl Fn(u64, f64) -> Option<f64>) -> Option<SegmentPrefix> {
        if !valid_bpm(self.base_bpm) {
            return None;
        }
        let mut starts = vec![0u64];
        let mut bpms = vec![self.base_bpm];
        let mut cum = vec![0.0f64];
        let mut acc = 0.0f64;
        let mut cursor = 0u64;
        let mut bpm = self.base_bpm;
        for (&point_tick, &point_bpm) in &self.points {
            if !valid_bpm(point_bpm) {
                return None;
            }
            acc += span(point_tick - cursor, bpm)?;
            cum.push(acc);
            starts.push(point_tick);
            bpms.push(point_bpm);
            cursor = point_tick;
            bpm = point_bpm;
        }
        Some(SegmentPrefix { starts, bpms, cum })
    }

    /// Prefix table for frame queries, built once per `(ppq, sample_rate)`.
    fn frames_prefix(&self, ppq: u64, sample_rate: u32) -> Option<std::sync::Arc<SegmentPrefix>> {
        let mut cache = self
            .prefix
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((cached_ppq, cached_rate, table)) = &cache.frames
            && *cached_ppq == ppq
            && *cached_rate == sample_rate
        {
            return table.clone();
        }
        let table = self
            .build_prefix(|delta, bpm| tick_span_frames(delta, bpm, ppq, sample_rate))
            .map(std::sync::Arc::new);
        cache.frames = Some((ppq, sample_rate, table.clone()));
        table
    }

    /// Prefix table for microsecond queries, built once per `ppq`.
    fn micros_prefix(&self, ppq: u64) -> Option<std::sync::Arc<SegmentPrefix>> {
        let mut cache = self
            .prefix
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((cached_ppq, table)) = &cache.micros
            && *cached_ppq == ppq
        {
            return table.clone();
        }
        let table = self
            .build_prefix(|delta, bpm| tick_span_micros(delta, bpm, ppq))
            .map(std::sync::Arc::new);
        cache.micros = Some((ppq, table.clone()));
        table
    }

    /// Test-only: whether a frame prefix table is currently cached for this key.
    #[cfg(test)]
    pub(crate) fn frames_prefix_ready(&self, ppq: u64, sample_rate: u32) -> bool {
        self.prefix
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .frames
            .as_ref()
            .is_some_and(|(p, s, table)| *p == ppq && *s == sample_rate && table.is_some())
    }

    /// Test-only: whether a microsecond prefix table is cached for this `ppq`.
    #[cfg(test)]
    pub(crate) fn micros_prefix_ready(&self, ppq: u64) -> bool {
        self.prefix
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .micros
            .as_ref()
            .is_some_and(|(p, table)| *p == ppq && table.is_some())
    }

    /// 是否没有映射点（所有 tick 同一速度）。
    #[must_use]
    pub fn is_constant(&self) -> bool {
        self.points.is_empty()
    }

    /// tick 0 的速度。
    #[must_use]
    pub const fn base_bpm(&self) -> f64 {
        self.base_bpm
    }

    /// 速度图的全部映射点（`tick` 升序、只含 tick $>0$ 的点）。
    pub fn points(&self) -> impl Iterator<Item = (u64, f64)> + '_ {
        self.points.iter().map(|(&tick, &bpm)| (tick, bpm))
    }

    /// 某个 tick 起生效的速度（映射点本身含在该段内）。
    #[must_use]
    pub fn bpm_at_tick(&self, tick: u64) -> f64 {
        self.points
            .range(..=tick)
            .next_back()
            .map_or(self.base_bpm, |(_, bpm)| *bpm)
    }

    /// tick → 帧（分段累加、**只取整一次**）。
    #[must_use]
    pub fn frames_at_tick(&self, tick: u64, ppq: u64, sample_rate: u32) -> Option<u64> {
        if self.points.is_empty() {
            return ticks_to_frames(tick, self.base_bpm, ppq, sample_rate);
        }
        if ppq == 0 || sample_rate == 0 || !valid_bpm(self.base_bpm) {
            return None;
        }
        if tick == 0 {
            return Some(0);
        }
        match self.frames_prefix(ppq, sample_rate) {
            Some(prefix) => {
                let segment = prefix.starts.partition_point(|&start| start <= tick) - 1;
                let frames = prefix.cum[segment]
                    + tick_span_frames(
                        tick - prefix.starts[segment],
                        prefix.bpms[segment],
                        ppq,
                        sample_rate,
                    )?;
                round_units(frames)
            }
            None => self.frames_at_tick_linear(tick, ppq, sample_rate),
        }
    }

    /// 原线性实现（OPT-07 之前 `frames_at_tick` 的逐字原代码）。
    fn frames_at_tick_linear(&self, tick: u64, ppq: u64, sample_rate: u32) -> Option<u64> {
        if self.points.is_empty() {
            return ticks_to_frames(tick, self.base_bpm, ppq, sample_rate);
        }
        if ppq == 0 || sample_rate == 0 || !valid_bpm(self.base_bpm) {
            return None;
        }
        if tick == 0 {
            return Some(0);
        }
        let mut frames = 0.0f64;
        let mut cursor = 0u64;
        let mut bpm = self.base_bpm;
        for (&point_tick, &point_bpm) in &self.points {
            if point_tick >= tick {
                break;
            }
            if !valid_bpm(point_bpm) {
                return None;
            }
            frames += tick_span_frames(point_tick - cursor, bpm, ppq, sample_rate)?;
            cursor = point_tick;
            bpm = point_bpm;
        }
        frames += tick_span_frames(tick - cursor, bpm, ppq, sample_rate)?;
        round_units(frames)
    }

    /// 两个 tick 之间真实经过的帧数（分段常速积分；`end_tick >= start_tick`）。
    #[must_use]
    pub fn frames_between_ticks(
        &self,
        start_tick: u64,
        end_tick: u64,
        ppq: u64,
        sample_rate: u32,
    ) -> Option<u64> {
        let delta_ticks = end_tick.checked_sub(start_tick)?;
        if self.points.is_empty() {
            return ticks_to_frames(delta_ticks, self.base_bpm, ppq, sample_rate);
        }
        let start_frame = self.frames_at_tick(start_tick, ppq, sample_rate)?;
        let end_frame = self.frames_at_tick(end_tick, ppq, sample_rate)?;
        end_frame.checked_sub(start_frame)
    }

    /// 从 `start_tick` 起、持续 `frames` 帧的跨度对应多少 tick。
    #[must_use]
    pub fn ticks_for_frames_from(
        &self,
        start_tick: u64,
        frames: u64,
        ppq: u64,
        sample_rate: u32,
        rounding: FrameToTickRounding,
    ) -> Option<u64> {
        if ppq == 0 || sample_rate == 0 || !valid_bpm(self.base_bpm) {
            return None;
        }
        if self.points.is_empty() {
            return match rounding {
                FrameToTickRounding::Ceil => {
                    frames_to_ticks_ceil(frames, ppq, self.base_bpm, sample_rate)
                }
                FrameToTickRounding::Round => {
                    let ticks = (frames as f64) * (ppq as f64) * self.base_bpm
                        / (f64::from(sample_rate) * 60.0);
                    if !ticks.is_finite() || ticks < 0.0 {
                        return None;
                    }
                    if ticks >= u64::MAX as f64 {
                        return Some(u64::MAX);
                    }
                    Some((ticks.round() as u64).max(1))
                }
            };
        }

        let min_bpm = self.points.values().copied().fold(self.base_bpm, f64::min);
        if !valid_bpm(min_bpm) {
            return None;
        }
        let mut high = frames_to_ticks_ceil(frames, ppq, min_bpm, sample_rate)?.saturating_add(4);
        while self.frames_between_ticks(
            start_tick,
            start_tick.saturating_add(high),
            ppq,
            sample_rate,
        )? < frames
        {
            if high == u64::MAX {
                return None;
            }
            high = high.saturating_mul(2).max(1);
        }
        let mut low = 0u64;
        while low < high {
            let mid = low + (high - low) / 2;
            if self.frames_between_ticks(
                start_tick,
                start_tick.saturating_add(mid),
                ppq,
                sample_rate,
            )? >= frames
            {
                high = mid;
            } else {
                low = mid.saturating_add(1);
            }
        }
        if rounding == FrameToTickRounding::Round && low > 0 {
            let below = low - 1;
            let above_frames = self.frames_between_ticks(
                start_tick,
                start_tick.saturating_add(low),
                ppq,
                sample_rate,
            )?;
            let below_frames = self.frames_between_ticks(
                start_tick,
                start_tick.saturating_add(below),
                ppq,
                sample_rate,
            )?;
            let above_diff = above_frames.abs_diff(frames);
            let below_diff = below_frames.abs_diff(frames);
            if below_diff < above_diff {
                return Some(below.max(1));
            }
        }
        Some(low.max(1))
    }

    /// `offset_samples` 个采样在 `tick` 所在速度段对应多少 tick（可正可负）。
    #[must_use]
    pub fn tick_delta_for_samples_at(
        &self,
        tick: u64,
        offset_samples: i64,
        ppq: u64,
        sample_rate: u32,
    ) -> Option<i64> {
        if offset_samples == 0 {
            return Some(0);
        }
        if ppq == 0 || sample_rate == 0 {
            return None;
        }
        let bpm = self.bpm_at_tick(tick);
        if !valid_bpm(bpm) {
            return None;
        }
        let ticks = (offset_samples as f64) * bpm * (ppq as f64) / (60.0 * f64::from(sample_rate));
        if !ticks.is_finite() {
            return None;
        }
        if ticks >= i64::MAX as f64 {
            return Some(i64::MAX);
        }
        if ticks <= i64::MIN as f64 {
            return Some(i64::MIN);
        }
        Some(ticks.round() as i64)
    }

    /// 帧 → tick（**向下取整**；[`frames_at_tick`](Self::frames_at_tick) 的逆方向）。
    #[must_use]
    pub fn ticks_at_frame(&self, frame: u64, ppq: u64, sample_rate: u32) -> Option<u64> {
        if ppq == 0 || sample_rate == 0 || !valid_bpm(self.base_bpm) {
            return None;
        }
        if self.points.is_empty() {
            return floor_ticks(frame, self.base_bpm, ppq, sample_rate);
        }
        match self.frames_prefix(ppq, sample_rate) {
            Some(prefix) => {
                #[allow(clippy::cast_precision_loss)]
                let frame = frame as f64;
                let segment = prefix.cum.partition_point(|&cum| cum <= frame) - 1;
                let frames_before = prefix.cum[segment];
                let bpm = prefix.bpms[segment];
                let cursor = prefix.starts[segment];
                let local = ticks_in_span(frame - frames_before, bpm, ppq, sample_rate)?;
                match prefix.starts.get(segment + 1) {
                    Some(&next_start) => {
                        Some(cursor.saturating_add(local.min(next_start - cursor)))
                    }
                    None => Some(cursor.saturating_add(local)),
                }
            }
            None => self.ticks_at_frame_linear(frame, ppq, sample_rate),
        }
    }

    /// 原线性实现（OPT-07 之前 `ticks_at_frame` 的逐字原代码）。
    fn ticks_at_frame_linear(&self, frame: u64, ppq: u64, sample_rate: u32) -> Option<u64> {
        if ppq == 0 || sample_rate == 0 || !valid_bpm(self.base_bpm) {
            return None;
        }
        if self.points.is_empty() {
            return floor_ticks(frame, self.base_bpm, ppq, sample_rate);
        }
        #[allow(clippy::cast_precision_loss)]
        let frame = frame as f64;
        let mut frames_before = 0.0f64;
        let mut cursor = 0u64;
        let mut bpm = self.base_bpm;
        for (&point_tick, &point_bpm) in &self.points {
            if !valid_bpm(point_bpm) {
                return None;
            }
            let span_frames = tick_span_frames(point_tick - cursor, bpm, ppq, sample_rate)?;
            let next = frames_before + span_frames;
            if frame < next {
                let local = ticks_in_span(frame - frames_before, bpm, ppq, sample_rate)?;
                return Some(cursor.saturating_add(local.min(point_tick - cursor)));
            }
            frames_before = next;
            cursor = point_tick;
            bpm = point_bpm;
        }
        let local = ticks_in_span(frame - frames_before, bpm, ppq, sample_rate)?;
        Some(cursor.saturating_add(local))
    }

    /// tick → 微秒（分段累加、**只取整一次**；[`frames_at_tick`](Self::frames_at_tick)
    #[must_use]
    pub fn micros_at_tick(&self, tick: u64, ppq: u64) -> Option<u64> {
        if ppq == 0 || !valid_bpm(self.base_bpm) {
            return None;
        }
        if tick == 0 {
            return Some(0);
        }
        match self.micros_prefix(ppq) {
            Some(prefix) => {
                let segment = prefix.starts.partition_point(|&start| start <= tick) - 1;
                let micros = prefix.cum[segment]
                    + tick_span_micros(tick - prefix.starts[segment], prefix.bpms[segment], ppq)?;
                round_units(micros)
            }
            None => self.micros_at_tick_linear(tick, ppq),
        }
    }

    /// 原线性实现（OPT-07 之前 `micros_at_tick` 的逐字原代码）。
    fn micros_at_tick_linear(&self, tick: u64, ppq: u64) -> Option<u64> {
        if ppq == 0 || !valid_bpm(self.base_bpm) {
            return None;
        }
        if tick == 0 {
            return Some(0);
        }
        let mut micros = 0.0f64;
        let mut cursor = 0u64;
        let mut bpm = self.base_bpm;
        for (&point_tick, &point_bpm) in &self.points {
            if point_tick >= tick {
                break;
            }
            if !valid_bpm(point_bpm) {
                return None;
            }
            micros += tick_span_micros(point_tick - cursor, bpm, ppq)?;
            cursor = point_tick;
            bpm = point_bpm;
        }
        micros += tick_span_micros(tick - cursor, bpm, ppq)?;
        round_units(micros)
    }

    /// 微秒 → tick（**向下取整**；[`ticks_at_frame`](Self::ticks_at_frame) 的微秒域
    #[must_use]
    pub fn ticks_at_micros(&self, micros: u64, ppq: u64) -> Option<u64> {
        if ppq == 0 || !valid_bpm(self.base_bpm) {
            return None;
        }
        if self.points.is_empty() {
            return floor_ticks_micros(micros, self.base_bpm, ppq);
        }
        match self.micros_prefix(ppq) {
            Some(prefix) => {
                #[allow(clippy::cast_precision_loss)]
                let micros = micros as f64;
                let segment = prefix.cum.partition_point(|&cum| cum <= micros) - 1;
                let micros_before = prefix.cum[segment];
                let bpm = prefix.bpms[segment];
                let cursor = prefix.starts[segment];
                let local = ticks_in_span_micros(micros - micros_before, bpm, ppq)?;
                match prefix.starts.get(segment + 1) {
                    Some(&next_start) => {
                        Some(cursor.saturating_add(local.min(next_start - cursor)))
                    }
                    None => Some(cursor.saturating_add(local)),
                }
            }
            None => self.ticks_at_micros_linear(micros, ppq),
        }
    }

    /// 原线性实现（OPT-07 之前 `ticks_at_micros` 的逐字原代码）。
    fn ticks_at_micros_linear(&self, micros: u64, ppq: u64) -> Option<u64> {
        if ppq == 0 || !valid_bpm(self.base_bpm) {
            return None;
        }
        if self.points.is_empty() {
            return floor_ticks_micros(micros, self.base_bpm, ppq);
        }
        #[allow(clippy::cast_precision_loss)]
        let micros = micros as f64;
        let mut micros_before = 0.0f64;
        let mut cursor = 0u64;
        let mut bpm = self.base_bpm;
        for (&point_tick, &point_bpm) in &self.points {
            if !valid_bpm(point_bpm) {
                return None;
            }
            let span_micros = tick_span_micros(point_tick - cursor, bpm, ppq)?;
            let next = micros_before + span_micros;
            if micros < next {
                let local = ticks_in_span_micros(micros - micros_before, bpm, ppq)?;
                return Some(cursor.saturating_add(local.min(point_tick - cursor)));
            }
            micros_before = next;
            cursor = point_tick;
            bpm = point_bpm;
        }
        let local = ticks_in_span_micros(micros - micros_before, bpm, ppq)?;
        Some(cursor.saturating_add(local))
    }
}

/// 合法速度：有限且 `> 0`（与 [`ticks_to_frames`] 同口径，⛔ 不额外的范围钳制）。
#[must_use]
fn valid_bpm(bpm: f64) -> bool {
    bpm.is_finite() && bpm > 0.0
}

/// 一段 `delta_ticks` 在 `bpm` 下的**未取整**帧数。
#[must_use]
fn tick_span_frames(delta_ticks: u64, bpm: f64, ppq: u64, sample_rate: u32) -> Option<f64> {
    #[allow(clippy::cast_precision_loss)]
    let delta = delta_ticks as f64;
    #[allow(clippy::cast_precision_loss)]
    let ppq = ppq as f64;
    let frames = delta * 60.0 * f64::from(sample_rate) / (bpm * ppq);
    frames.is_finite().then_some(frames)
}

/// 未取整的量（帧或微秒）→ `u64`（四舍五入、饱和；与 [`tick_to_sample`] 同一套哨兵）。
#[must_use]
fn round_units(frames: f64) -> Option<u64> {
    let rounded = frames.round();
    if !rounded.is_finite() || rounded < 0.0 {
        return None;
    }
    if rounded >= u64::MAX as f64 {
        return Some(u64::MAX);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rounded = rounded as u64;
    Some(rounded)
}

/// 一帧偏移 → 段内 tick（向下取整，夹到 `u64`）。
#[must_use]
fn ticks_in_span(frames: f64, bpm: f64, ppq: u64, sample_rate: u32) -> Option<u64> {
    #[allow(clippy::cast_precision_loss)]
    let ppq = ppq as f64;
    let ticks = frames * bpm * ppq / (60.0 * f64::from(sample_rate));
    if !ticks.is_finite() || ticks < 0.0 {
        return None;
    }
    if ticks >= u64::MAX as f64 {
        return Some(u64::MAX);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ticks = ticks.floor() as u64;
    Some(ticks)
}

/// 空表（恒定速度）的帧 → tick：与 `yeban-render::automation::tick_at_frame`
#[must_use]
fn floor_ticks(frame: u64, bpm: f64, ppq: u64, sample_rate: u32) -> Option<u64> {
    #[allow(clippy::cast_precision_loss)]
    let ticks = (frame as f64) * (ppq as f64) * bpm / (f64::from(sample_rate) * 60.0);
    if !ticks.is_finite() || ticks < 0.0 {
        return None;
    }
    if ticks >= u64::MAX as f64 {
        return Some(u64::MAX);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ticks = ticks.floor() as u64;
    Some(ticks)
}

/// 一秒的微秒数（微秒域换算的分母；以 `f64` 写出，求值顺序是契约的一部分）。
const MICROS_PER_SECOND: f64 = 1_000_000.0;

/// 一段 `delta_ticks` 在 `bpm` 下的**未取整**微秒数。
#[must_use]
fn tick_span_micros(delta_ticks: u64, bpm: f64, ppq: u64) -> Option<f64> {
    #[allow(clippy::cast_precision_loss)]
    let delta = delta_ticks as f64;
    #[allow(clippy::cast_precision_loss)]
    let ppq = ppq as f64;
    let micros = delta * 60.0 * MICROS_PER_SECOND / (bpm * ppq);
    micros.is_finite().then_some(micros)
}

/// 一段微秒偏移 → 段内 tick（向下取整，夹到 `u64`；[`ticks_in_span`] 的微秒域对偶）。
#[must_use]
fn ticks_in_span_micros(micros: f64, bpm: f64, ppq: u64) -> Option<u64> {
    #[allow(clippy::cast_precision_loss)]
    let ppq = ppq as f64;
    let ticks = micros * bpm * ppq / (60.0 * MICROS_PER_SECOND);
    if !ticks.is_finite() || ticks < 0.0 {
        return None;
    }
    if ticks >= u64::MAX as f64 {
        return Some(u64::MAX);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ticks = ticks.floor() as u64;
    Some(ticks)
}

/// 空表（恒定速度）的微秒 → tick：`µs × ppq × bpm / (1_000_000 × 60)`，向下取整。
#[must_use]
fn floor_ticks_micros(micros: u64, bpm: f64, ppq: u64) -> Option<u64> {
    #[allow(clippy::cast_precision_loss)]
    let ticks = (micros as f64) * (ppq as f64) * bpm / (MICROS_PER_SECOND * 60.0);
    if !ticks.is_finite() || ticks < 0.0 {
        return None;
    }
    if ticks >= u64::MAX as f64 {
        return Some(u64::MAX);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ticks = ticks.floor() as u64;
    Some(ticks)
}

/// 每 tick 的帧数：`60 × sample_rate / (bpm × ppq)`（**唯一实现**）。
#[must_use]
pub fn samples_per_tick(bpm: f64, ppq: u64, sample_rate: u32) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let ppq = ppq as f64;
    60.0 * f64::from(sample_rate) / (bpm * ppq)
}

/// tick × 每 tick 帧数 → 帧位置（**四舍五入到最近帧，半值远离零**；唯一实现）。
#[must_use]
pub fn tick_to_sample(tick: u64, samples_per_tick: f64) -> Option<u64> {
    if !samples_per_tick.is_finite() || samples_per_tick <= 0.0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let samples = (tick as f64 * samples_per_tick).round();
    if !samples.is_finite() || samples < 0.0 {
        return None;
    }
    if samples >= (u64::MAX as f64) {
        return Some(u64::MAX);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let samples = samples as u64;
    Some(samples)
}

/// tick → 帧（四舍五入到最近帧；**唯一实现**）。
#[must_use]
pub fn ticks_to_frames(tick: u64, bpm: f64, ppq: u64, sample_rate: u32) -> Option<u64> {
    if ppq == 0 || !bpm.is_finite() || bpm <= 0.0 || sample_rate == 0 {
        return None;
    }
    tick_to_sample(tick, samples_per_tick(bpm, ppq, sample_rate))
}

/// 帧 → tick（**向上取整**，下界 1）。
#[must_use]
pub fn frames_to_ticks_ceil(frames: u64, ppq: u64, bpm: f64, sample_rate: u32) -> Option<u64> {
    if ppq == 0 || !bpm.is_finite() || bpm <= 0.0 || sample_rate == 0 {
        return None;
    }
    let ticks = (frames as f64) * (ppq as f64) * bpm / (f64::from(sample_rate) * 60.0);
    if !ticks.is_finite() || ticks < 0.0 {
        return None;
    }
    if ticks >= u64::MAX as f64 {
        return Some(u64::MAX);
    }
    Some((ticks.ceil() as u64).max(1))
}
