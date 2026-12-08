//! 时间基准的**纯换算**：音频帧 ↔ tick [MODEL-AST-001]。
//!
//! ## 为什么住在模型层
//!
//! 「一段 N 帧的素材占多少个 tick」是**模型时间基准**的算术，不是某个入口的私事：
//! 它只用到 [`crate::PPQ`]（960）＋ 工程速度 ＋ 采样率，没有 I/O、没有第三方 crate、
//! 没有会话状态 ⇒ 放在这里可以被 `yeban-app`（录音落点）与 `yeban-mcp`（音频导入）
//! 的**任何**一侧调用，而不必让 app 去够一个默认关闭的可选 crate。
//!
//! ## tick → 帧：唯一实现在这里（`#247`）
//!
//! 引擎的 `synth::tick_to_sample` / `samples_per_tick` 与 MCP 的
//! `render_math::ticks_to_frames` 曾经是**两份代数等价、浮点求值不等价**的实现：
//! 引擎先算 `samples_per_tick = 60 × sr / (bpm × ppq)` 再乘 tick，MCP 先算
//! `tick × 60 / ppq / bpm` 再乘 sr。⇒ 44.1 kHz 上实测 **118 处**一帧级分歧
//! （`bpm=60, sr=44100, tick=168`：引擎 **7718** vs MCP **7717**）。
//! 自 `#247` 起只有 [`ticks_to_frames`]（以及它拆出的 [`samples_per_tick`] /
//! [`tick_to_sample`]）做这件事；两个消费者都只调用这里，⛔ 不再各留一份。
//!
//! ## 为什么跨平台可复现
//!
//! 本模块的 tick → 帧只用 `+ - * /` 与 `f64::round`：
//!
//! - IEEE 754 要求基本运算**正确舍入**，`f64` 的格式与舍入规则在所有 Rust 目标上
//!   相同；Rust 默认**不**把 `a * b + c` 收缩成 FMA（没有 fast-math），源码里也
//!   没有 `mul_add`；
//! - `f64::round` 是 IEEE 754 的 `roundToIntegralTiesAway`，不是超越函数、
//!   不经过宿主 `libm`；
//! - 运算顺序在源码里**固定**，没有 `cfg(target_arch)` 分支、没有 SIMD 重结合。
//!
//! ⇒ 同一组输入在任何目标上得到同一组 `f64` 位型，再转成同一个 `u64`。
//! 这与 `#233` 的口径一致：**只有**超越函数才必须走 `libm`，这里一个都没有。
//!
//! ## 反向：唯一实现在这里（`#248` 收口）
//!
//! [`frames_to_ticks_ceil`] 最初只有 `yeban-mcp::domain::render_math` 一份；`#247`
//! 把它逐字搬进本模块时，两边仍然各留一份（本模块文档当时如实登记了这条重复）。
//! `#248` 删掉 MCP 的那份副本：`yeban_import_audio` 的 `durationTicks` 缺省值**直接
//! 调用**本函数。`yeban-app` 的录音落点（`record_landing`）本来就调用这里。
//!
//! ⚠ **它只回答"摆放时值"，不回答"事件送达时刻"**：`yeban-app` 的
//! `midi_notes::frames_to_ticks`（块边界）与 `import_logic::frames_to_ticks`
//! （素材时长）是另外两种**取整方向**（floor／round），⛔ 不是本函数的副本，
//! 也没有被 `#248` 改动 —— 它们的作用对象不是 `ClipPlacement.duration_ticks`。
//!
//! ## 公式（帧 → tick）
//!
//! ```text
//! 秒数      = frames / sample_rate
//! 四分音符数 = 秒数 × bpm / 60
//! tick 数   = 四分音符数 × PPQ
//!           = ceil(frames × PPQ × bpm / (sample_rate × 60))
//! ```
//!
//! **向上取整**（不是四舍五入、也不是向下）：换算的对象是**摆放时值**，向上取整
//! 保证素材尾部不足一 tick 的部分不会被切掉；向下取整会让最后几帧永远听不到，
//! 那是一种静默丢音。`frames × PPQ × bpm / (sample_rate × 60)` 只有 `+ - * /` 与
//! `f64::ceil`（`roundToIntegralTiesAway`），没有超越函数，求值顺序固定 ⇒ 与
//! 正向同一套跨平台可复现论证（见上节）。
//!
//! 结果下界是 **1**：`ClipPlacement::validate` 拒绝零时值，而 0 帧素材也不该产出
//! 一个会被模型层拒掉的 0（本函数对 0 帧返回 `Some(1)`，与既有实现对账）。
//!
//! ## 分段常速：[`TempoMap`]（`#339`）
//!
//! `YebanProjectV1::tempo_map` 早已能写（`setTempoPoint`／MIDI 导入），但渲染器与
//! 引擎此前**只读** `project.bpm` ⇒ 变速被静默忽略。[`TempoMap`] 是那份映射的
//! 播放投影：`base_bpm` 在 tick 0 生效，点 `(tick, bpm)` 表示**从该 tick 起**换成
//! `bpm`。空表**逐位委托** [`ticks_to_frames`]（既有工程一个样本都不变）。
//!
//! 非空表按段累加**未取整**的帧数，最后只 `round` 一次：
//!
//! ```text
//! frames(tick) = round( Σ 段长tick × 60 × sample_rate / (段bpm × ppq) )
//! ```
//!
//! 逐段取整会在每个变速点引入最多半帧的累积误差；只取整一次让整条时间轴仍是
//! 求值顺序固定（段的遍历顺序 = tick 升序），没有超越函数 ⇒ 与
//! 本模块其余换算同一套跨平台可复现论证。
//!
//! OPT-07：换算本身改走**编译态前缀表**——建表时把每段的未取整量按原顺序
//! 累加一次，查询时 `partition_point` 二分定位再加单段残余；前缀和的累加顺序
//! 与原线性实现完全一致 ⇒ 逐位相同。建表依赖查询参数（帧域依赖 `ppq` 与
//! `sample_rate`，微秒域依赖 `ppq`），故按参数键惰性缓存；任一点病态则该键
//! 记为不可建表，查询回退到原线性实现（只校验它实际走过的点，答案不变）。
//!
//! ## 微秒 ↔ tick：硬件时间戳（审计 #17）
//!
//! [`TempoMap::micros_at_tick`] / [`TempoMap::ticks_at_micros`] 是上面分段积分在
//! **微秒**域的对偶（1 秒 = 1_000_000 µs，相当于把 `sample_rate` 换成 1_000_000）：
//! 硬件 MIDI 采集的时间戳是微秒，录音落点（`yeban-app` 的 `midi_notes`）经此换算。
//! 此前采集侧把「1 秒 = 一个四分音符」写死（= 60 BPM），非 60 BPM 工程的录音
//! 落点整体缩放出错（120 BPM 下缩水 50%）；写死点已删，唯一实现收口在这里，
//! 与帧域同一套求值顺序与跨平台可复现论证。

use std::collections::BTreeMap;

/// One precomputed segment table for a fixed query parameter set.
///
/// `starts[i]` / `bpms[i]` describe the i-th segment (segment 0 starts at
/// tick 0 with `base_bpm`); `cum[i]` is the unrounded units accumulated up
/// to `starts[i]` (`cum[0] == 0.0`), summed in the original segment order,
/// so a query `cum[k] + residual` reproduces the linear implementation bit
/// for bit.
#[derive(Clone, Debug)]
struct SegmentPrefix {
    starts: Vec<u64>,
    bpms: Vec<f64>,
    cum: Vec<f64>,
}

/// Lazily built prefix tables, keyed by the query parameters they were built
/// for (frame units depend on `ppq` and `sample_rate`, micro units on `ppq`).
///
/// A `None` table for a key means that key is *poisoned*: some tempo point is
/// degenerate (or a span overflowed), so the table cannot be built — queries
/// for that key fall back to the original linear code, which answers exactly
/// what it answered before (it only validates the points it actually walks).
#[derive(Debug, Default)]
struct PrefixCache {
    frames: Option<(u64, u32, Option<std::sync::Arc<SegmentPrefix>>)>,
    micros: Option<(u64, Option<std::sync::Arc<SegmentPrefix>>)>,
}

/// 分段常速的时间基准（`YebanProjectV1::bpm` ＋ `tempo_map` 的播放投影）。
///
/// 语义：`tick 0` 用 [`base_bpm`](Self::base_bpm)；映射点 `(tick, bpm)` 表示
/// **从该 tick 起**（含该 tick）速度变为 `bpm`。模型层校验映射点 `tick > 0`、
/// `bpm` 有限且落在 `MIN_BPM..=MAX_BPM`，本类型仍对病态输入返回 `None`，
/// 与 [`ticks_to_frames`] 同口径（⛔ 不 panic、⛔ 不发明一个 0）。
///
/// ⚠ 空表是**兼容性承诺**：[`frames_at_tick`](Self::frames_at_tick) 直接调用
/// [`ticks_to_frames`]，因此与 `#339` 之前逐位相同。所有"无变速"工程都走这条路径。
pub struct TempoMap {
    base_bpm: f64,
    points: BTreeMap<u64, f64>,
    /// Lazily built prefix tables (OPT-07). Derived state only: it is never
    /// part of equality, and a clone starts with an empty cache.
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
///
/// 不同调用方有**承重**的既有口径：录音落点用 `Ceil`（最后几帧不能丢），
/// Logic 音频区域导入用 `Round`（`#152` 的长度读数）。口径集中在这里，
/// 调用方不再各写一份算式。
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
    ///
    /// Returns `None` when any tempo point is degenerate or a span overflows
    /// — the caller then falls back to the linear code for that parameter key
    /// (the linear code only validates the points it actually walks, so its
    /// answers for queries before the bad point are unchanged).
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
    /// `None` means this key is poisoned (see [`PrefixCache`]).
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
    /// `None` means this key is poisoned (see [`PrefixCache`]).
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
    ///
    /// 实时侧的 `EngineSnapshot` 在**控制线程**遍历它，把 `f64` BPM 量化成
    /// 整数微 BPM 后交给走带；本方法本身不分配、不加锁。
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
    ///
    /// 空表 ⇒ 逐位等于 [`ticks_to_frames`]（兼容性承诺）。
    /// 病态输入（`ppq == 0`、`sample_rate == 0`、任一经过的 `bpm` 非有限或 `<= 0`）
    /// ⇒ `None`。结果饱和到 `u64::MAX`（⛔ 不回绕）。
    /// OPT-07：非空表走编译态前缀表（二分定位＋单段残余）；前缀表不可用
    /// （病态点）时回退到原线性实现，答案与原来逐位相同。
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
                // `starts[0] == 0 <= tick` 恒成立，故段下标一定存在。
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
            // 病态键：线性实现只校验它实际走过的点，答案与原来逐位相同。
            None => self.frames_at_tick_linear(tick, ppq, sample_rate),
        }
    }

    /// 原线性实现（OPT-07 之前 `frames_at_tick` 的逐字原代码）。
    ///
    /// 前缀表不可用时回退到它；等价性判据也拿它当参照。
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
    ///
    /// 空表 ⇒ 逐位等于 [`ticks_to_frames`]`(end_tick - start_tick)`（兼容性承诺）。
    /// 非空表 ⇒ 用两个**绝对**帧位置相减，与引擎 `TickTimebase` 的
    /// `frames_at_tick(anchor + local) - frames_at_tick(anchor)` 同一口径；
    /// 不能直接把 `delta_ticks` 从 tick 0 起算 —— 那会忽略起点之前的变速段。
    ///
    /// `end_tick < start_tick`、病态速度/采样率 ⇒ `None`。
    ///
    /// OPT-07：两次绝对调用各自走前缀表二分，故整体也是 O(log N)；不改成
    /// 直接前缀差再舍入 —— 那会改变“每段只舍入一次”的口径。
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
    ///
    /// 空表 ⇒ `Round` 走 `#152` 的四舍五入、`Ceil` 走
    /// [`frames_to_ticks_ceil`]；两条都与旧实现逐位相同。
    /// 非空表 ⇒ 在 `[0, upper]` 上二分最小 `delta` 使
    /// [`frames_between_ticks`](Self::frames_between_ticks)`(start, start + delta) >= frames`；
    /// `Round` 再在 `delta` 与 `delta - 1` 之间选帧差更接近 `frames` 的一侧。
    ///
    /// `ppq == 0`、`sample_rate == 0`、任一经过的速度病态 ⇒ `None`。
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
        // 极端帧数/进位边界：确保上界真的覆盖目标帧数。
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
    ///
    /// 空表 ⇒ 与 `T-FIX-584` 的既有算式逐位相同
    /// （`round(offset × base_bpm × ppq / (60 × rate))`）。
    /// 非空表 ⇒ 用 `tick` 所在段的局部速度；采样偏移本身很小（相位对齐），
    /// 不跨段积分。`offset == 0` ⇒ `Some(0)`。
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
    ///
    /// 用途：自动化曲线的**块起点**读数（每块最多 128 帧，块级取一次）。
    /// 空表路径与 `yeban-render` 既有的 `tick_at_frame` **同一条算式、同一个顺序**
    /// ⇒ 无变速工程的自动化读数逐位不变。
    /// OPT-07：非空表走编译态前缀表（二分定位段内）；前缀表不可用
    /// （病态点）时回退到原线性实现，答案与原来逐位相同。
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
                // `cum[0] == 0.0 <= frame` 恒成立，故段下标一定存在；末段无上界。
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
            // 病态键：线性实现逐点校验，答案与原来逐位相同。
            None => self.ticks_at_frame_linear(frame, ppq, sample_rate),
        }
    }

    /// 原线性实现（OPT-07 之前 `ticks_at_frame` 的逐字原代码）。
    ///
    /// 前缀表不可用时回退到它；等价性判据也拿它当参照。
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
    /// 的微秒域对偶，1 秒 = 1_000_000 µs）。
    ///
    /// 用途：硬件时间戳域的正向读数（例：某个 tick 在采集时间轴上是第几微秒）。
    /// 病态输入（`ppq == 0`、任一经过的 `bpm` 非有限或 `<= 0`）⇒ `None`。
    /// 结果饱和到 `u64::MAX`（⛔ 不回绕）。
    /// OPT-07：非空表走编译态前缀表（二分定位＋单段残余）；前缀表不可用
    /// （病态点）时回退到原线性实现，答案与原来逐位相同。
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
                // `starts[0] == 0 <= tick` 恒成立，故段下标一定存在。
                let segment = prefix.starts.partition_point(|&start| start <= tick) - 1;
                let micros = prefix.cum[segment]
                    + tick_span_micros(tick - prefix.starts[segment], prefix.bpms[segment], ppq)?;
                round_units(micros)
            }
            // 病态键：线性实现只校验它实际走过的点，答案与原来逐位相同。
            None => self.micros_at_tick_linear(tick, ppq),
        }
    }

    /// 原线性实现（OPT-07 之前 `micros_at_tick` 的逐字原代码）。
    ///
    /// 前缀表不可用时回退到它；等价性判据也拿它当参照。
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
    /// 对偶）。硬件 MIDI 时间戳（`midir` 微秒）落成工程 tick 的**唯一实现**
    /// （审计 #17：此前采集侧写死 60 BPM 的算式已删）。
    ///
    /// 空表路径与旧写死算式在 60 BPM 下**逐位相同**（判据以整数算式
    /// `µs × ppq / 1_000_000` 全域对账），非 60 BPM 工程按映射分段走查。
    /// 病态输入 ⇒ `None`（调用方映射成自己的哨兵，⛔ 不许悄悄回退到某个速度）。
    /// OPT-07：非空表走编译态前缀表（二分定位段内）；前缀表不可用
    /// （病态点）时回退到原线性实现，答案与原来逐位相同。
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
                // `cum[0] == 0.0 <= micros` 恒成立，故段下标一定存在；末段无上界。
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
            // 病态键：线性实现逐点校验，答案与原来逐位相同。
            None => self.ticks_at_micros_linear(micros, ppq),
        }
    }

    /// 原线性实现（OPT-07 之前 `ticks_at_micros` 的逐字原代码）。
    ///
    /// 前缀表不可用时回退到它；等价性判据也拿它当参照。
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
///
/// 运算顺序是契约的一部分：`delta × 60 × sr / (bpm × ppq)`（先乘、后除）。
/// 只有 `+ - * /`，没有超越函数 ⇒ 跨平台逐位相同。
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
/// **同一条算式与顺序**（`frame × ppq × bpm / (sr × 60)`，向下取整）。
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
///
/// 运算顺序是契约的一部分：`delta × 60 × 1_000_000 / (bpm × ppq)`
/// （与 [`tick_span_frames`] 同形，先乘、后除）。只有 `+ - * /`，没有超越函数。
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
///
/// ⚠ 求值顺序与 `yeban-midi-io::ticks_from_origin_us` 的恒定速度算式**逐字同形**
/// ⇒ 两侧在同一 `(µs, bpm)` 下逐位相等（`yeban-app` 有一条交叉对账判据钉住）。
/// 60 BPM 时逐位等于审计 #17 之前的整数算式 `µs × ppq / 1_000_000`
/// （判据以整数算式全域对账，见本模块测试）。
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
///
/// ⚠ 运算顺序是契约的一部分（见模块文档「为什么跨平台可复现」）：
/// **先**算这个比值，**再**由 [`tick_to_sample`] 乘 tick。改成
/// `tick × 60 / ppq / bpm × sample_rate` 是代数等价的，但会在 44.1 kHz 上产生
/// 一帧级分歧（`bpm=60, tick=168`：前者 7718、后者 7717，`#247`）。
///
/// 本函数**不做**病态兜底：`bpm <= 0`／非有限或 `ppq == 0` 会得到 `inf`/`NaN`，
/// 由 [`tick_to_sample`] 统一拒绝；缺省速度/采样率的兜底属于调用方（引擎保留
/// 120 BPM / 48 kHz 的既有语义，MCP 保留"病态 ⇒ 0"的既有语义）。
#[must_use]
pub fn samples_per_tick(bpm: f64, ppq: u64, sample_rate: u32) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let ppq = ppq as f64;
    60.0 * f64::from(sample_rate) / (bpm * ppq)
}

/// tick × 每 tick 帧数 → 帧位置（**四舍五入到最近帧，半值远离零**；唯一实现）。
///
/// 非有限或 `<= 0` 的 `samples_per_tick` 返回 `None`（调用方跳过该音符，
/// ⛔ 绝不 panic）。结果饱和到 `u64::MAX`（⛔ 不回绕成 0）。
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
///
/// 公式：`frames = round(tick × 60 × sample_rate / (bpm × ppq))`。
/// 求值顺序固定为：先 [`samples_per_tick`]，再 [`tick_to_sample`]。
/// ⚠ 不要改写成 `tick × 60 / ppq / bpm × sample_rate`：代数等价，但
/// 44.1 kHz 的 `tick=168, bpm=60` 会给出 **7717** 而不是 **7718** ——
/// 那正是 `#247` 收口前 MCP 与引擎的分歧来源。
///
/// 病态输入（`ppq == 0`、`bpm <= 0`／非有限、`sample_rate == 0`）返回 `None`：
/// 调用方各自映射成自己的哨兵（MCP 用 `0`，引擎在调用前已经把速度/采样率
/// 兜底成 120 BPM / 48 kHz）。`tick == 0` 返回 `Some(0)`；溢出饱和到
/// `u64::MAX`（⛔ 不回绕）。
///
/// # 例子
///
/// ```
/// use yeban_model::{PPQ, time_math::ticks_to_frames};
///
/// // 1 秒 @ 48 kHz @ 120 BPM / 960 PPQ。
/// assert_eq!(ticks_to_frames(1_920, 120.0, PPQ, 48_000), Some(48_000));
/// // 44.1 kHz 的半帧恰好落在 `.5`：半值远离零 ⇒ 7718（⛔ 不是 7717）。
/// assert_eq!(ticks_to_frames(168, 60.0, PPQ, 44_100), Some(7_718));
/// // 病态输入没有答案。
/// assert_eq!(ticks_to_frames(1, 0.0, PPQ, 48_000), None);
/// ```
#[must_use]
pub fn ticks_to_frames(tick: u64, bpm: f64, ppq: u64, sample_rate: u32) -> Option<u64> {
    if ppq == 0 || !bpm.is_finite() || bpm <= 0.0 || sample_rate == 0 {
        return None;
    }
    tick_to_sample(tick, samples_per_tick(bpm, ppq, sample_rate))
}

/// 帧 → tick（**向上取整**，下界 1）。
///
/// **唯一实现**（`#248`）：`yeban-mcp` 的 `yeban_import_audio`（`durationTicks`
/// 缺省值）与 `yeban-app` 的录音落点（`record_landing`）都调用这里，⛔ 不再各留
/// 一份 `ceil` 算式。`ceil` 而不是 `round`／`floor` 的理由见模块文档：它保护的是
/// **摆放时值的尾部**（向下取整会让最后几帧永远听不到）。
///
/// `sample_rate` 是**这些帧自己的**采样率（Hz）：`frames` 是它在那个速率下数出来的
/// 样本数，把它换成秒必须除它自己的速率。产品路径上录音 WAV 与工程同为 48 kHz
/// （`RecordOptions::default().sample_rate = 48_000`、工程缺省 48 kHz），但函数本身
/// 不假设两者相等 —— 用错速率会把时值算成另一个秒数。
///
/// 病态输入（`ppq == 0`、`bpm <= 0`／非有限、`sample_rate == 0`）返回 `None`：
/// 这里**没有**安全的哨兵值（0 会被 [`crate::ClipPlacement::validate`] 拒绝，
/// 1 会凭空造出一 tick 的素材）⇒ 调用方必须显式处置，⛔ 不许悄悄写一个 0。
///
/// # 例子
///
/// ```
/// use yeban_model::{PPQ, time_math::frames_to_ticks_ceil};
///
/// // 0.5 秒 @ 48 kHz @ 120 BPM：0.5 × 2 = 1 个四分音符 = 960 tick。
/// assert_eq!(frames_to_ticks_ceil(24_000, PPQ, 120.0, 48_000), Some(960));
/// // 0 帧仍给出下界 1（0 会被 ClipPlacement::validate 拒绝）。
/// assert_eq!(frames_to_ticks_ceil(0, PPQ, 120.0, 48_000), Some(1));
/// // 病态输入没有哨兵值。
/// assert_eq!(frames_to_ticks_ceil(1, PPQ, 0.0, 48_000), None);
/// ```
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
