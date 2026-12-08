//! 反馈梳状滤波器（合成器的"谐振器"滤波器类型）。[ARCH-RT-001]
//!
//! Ported from synth-core (MIT, Copyright (c) 2026 GROOVE SYNTH GS-1 contributors)
//! `src/dsp/comb.rs`（含其全部回归测试，两个测试模块已合并）。
//!
//! 一条短延迟自己喂自己，并在环内加阻尼：把延迟调到截止频率（即延迟里正好一个
//! 波长），它就会在那个音高上鸣响——这正是拨弦、金属与机器人音色的性格来源。
//! 缓冲区在设置采样率时分配一次，绝不在渲染循环里分配 [ARCH-RT-001]。
//!
//! ## 与来源的差异
//!
//! 1. `prepare` → [`CombFilter::prepare`]（保持名字：它明确表达"分配 + 置位"），
//!    并标注只能在音频回调之外调用；
//! 2. `set` → [`CombFilter::tune`]：来源的 `set` 与滤波器模块的 `set` 同名但语义
//!    完全不同（这里是"定音高"），改名以消除歧义；
//! 3. 五个 `*_for_debug` 访问器收敛成正常的只读 getter
//!    （[`CombFilter::feedback`]、[`CombFilter::damp`]、[`CombFilter::delay_samples`]、
//!    [`CombFilter::buffer_len`]）——它们是公开 API 的一部分，不该带"debug"字样；
//! 4. `process` 用 `zip` 而不是按下标写 `out[i]`：来源在 `out` 比 `input` 短时会
//!    越界 panic，而实时路径上宁可少写也不能展开栈；
//! 5. 白噪声测试改用本 crate 的 [`crate::noise::Rng`]（确定性相同、断言不变）。
//!
//! ## 非有限输入样本（本轮补齐）
//!
//! 本滤波器是**递归**的：`buf[i] = x + damped(buf) · feedback`，`feedback ≤ 0.96`。
//! 一个 `NaN`／`±∞` 样本会被原样留在环里，此后读出的 `delayed` 永远非有限，
//! 且隔直状态 `dc` 与阻尼状态也被污染，**输入恢复干净也回不来** ——
//! [`CombFilter::reset`] 是唯一出路。实时路径上无法报错，只能在入口回落。
//!
//! ⇒ [`CombFilter::process`] 在更新 `dc` 与写环之前过 `math::finite_or_zero`：
//! `NaN` 与 `±∞` 归 `0.0`，**有限样本逐位不变**（既有读数一个比特都不改）。
//! 未准备时的直通**不**经过守卫（没有样本进入递归）。
//!
//! ⚠ 守卫**不**覆盖"有限但极大"的输入（`3e38 · 0.96` 仍可能溢出成 `∞`）；
//! 那条归调用方的电平口径管（同 `math::finite_or_zero` 的文档）。
//!
//! ## 延迟长度变更（本轮补齐）
//!
//! [`CombFilter::tune`] 会把长度 `len` 改成"采样率 ÷ 音高"。**改前的写法**把写头
//! 按 `len` 回绕、并在同一个槽位读/写，于是环只用到 `buf[0..len)`：长度**变短**时
//! `buf[len..]` 那一整段就不再被触碰，里面留着上一次（更长）延迟写进去、此后从未被
//! 读出的旧音频；长度再**变长**时那些槽位重新进入环，那份旧音频就被当成延迟输出
//! 重放出来（一段"幽灵回声"）。它**取决于上一次的处理历史** ⇒ 同一段输入、同一组
//! 参数，因为中间调过一次音高而得到不同的输出，不是 [ARCH-DET-001] 允许的可复现输出。
//!
//! ⇒ 本版把写头改成按**缓冲容量**回绕（`buf` 的长度，[`CombFilter::prepare`] 里
//! 一次分配、此后只增长不缩小），读抽头固定在写头**之前 `len` 帧**处。抽头读到的
//! 因此永远是"`len` 帧之前写进去的那个样本"，与上一次用的是什么长度无关：长度怎么改
//! 都**不需要**清线，也不会重放线外的东西，而线里已有的尾巴照旧保留（换长度不擦掉
//! 谐振器的状态）。**定长运行下两种写法的输出逐位相同** —— 判据
//! `comb::tests::a_fixed_length_matches_a_textbook_ring_buffer_bit_for_bit` 用一个
//! "写头按 `len` 回绕"的教科书环当参照实现逐位对账，因此既有音色与既有读数一个比特
//! 都不改；变的只是"换长度那一刻之后"的输出。
//!
//! ⚠ 代价（诚实边界）：本器件**不**对长度变更做交叉淡化，也**不做**分数延迟插值 ——
//! 抽头是**整帧**跳过去的，换长度那一下本来就是一次跳变（改前也一样，只是改前跳到的
//! 位置可能是线外的旧音频）。要平滑扫频的调用方应在**器件之外**做参数平滑，或把长度
//! 量化到可接受的步长。这条取舍与 [`crate::reverb`]／[`crate::convolution_reverb`] 的
//! 预延迟**不同**：那两条线是纯延迟（尾巴在梳状组里，清线碰不到尾巴），而本器件的线
//! **就是**谐振器本体，所以这里选"保留历史、换抽头距离"而不是"清线"。

use crate::math::finite_or_zero;

/// 允许的最低梳状频率，它决定缓冲区大小：96 kHz 下 30 Hz 的梳需要 3200 个样本。
pub const MIN_FREQ_HZ: f32 = 30.0;

/// 缓冲区按这个采样率上限预留。
pub const MAX_SR: f32 = 96_000.0;

/// 缓冲区样本数上限。
pub const MAX_LEN: usize = (MAX_SR / MIN_FREQ_HZ) as usize + 4;

/// 反馈梳状滤波器。
pub struct CombFilter {
    /// 延迟线，长度 = 缓冲区**容量**（[`CombFilter::prepare`] 按采样率定，此后只增长）。
    buf: Vec<f32>,
    /// 当前延迟长度（帧），由 [`CombFilter::tune`] 设定；读抽头就在写头**之前**这么多帧。
    len: usize,
    /// 写头在 `buf` 里的位置。它按**缓冲容量**回绕（不是按 `len`）—— 见模块文档
    /// 「延迟长度变更」：容量固定的环在换长度时既不必清线，也不会重放线外的旧音频。
    index: usize,
    /// 反馈路径里的一极点阻尼（防止高反馈时鸣响变成嗡嗡声）。
    damp_state: f32,
    damp: f32,
    feedback: f32,
    dc: f32,
    idle_silent: bool,
}

impl CombFilter {
    /// 构造一个**未准备**的实例（直通）。缓冲区在 [`Self::prepare`] 里分配。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: Vec::new(),
            len: 1,
            index: 0,
            damp_state: 0.0,
            damp: 0.3,
            feedback: 0.7,
            dc: 0.0,
            idle_silent: true,
        }
    }

    /// 按 `sample_rate` 分配延迟线 [ARCH-RT-001]。
    ///
    /// **这是本类型唯一会分配的方法**（且只在需要扩容时才分配），
    /// 必须在音频回调之外调用。分配出来的长度是**容量**：写头按它回绕，读抽头则在
    /// 写头之前 `len` 帧处（见模块文档「延迟长度变更」）。容量只增长、不缩小。
    pub fn prepare(&mut self, sample_rate: f32) {
        let sample_rate = crate::math::sanitise_sample_rate(sample_rate);
        let max = ((sample_rate.min(MAX_SR) / MIN_FREQ_HZ) as usize + 4).min(MAX_LEN);
        if self.buf.len() < max {
            self.buf = vec![0.0; max];
        }
        self.len = 1;
        self.index = 0;
        self.buf.fill(0.0);
        self.damp_state = 0.0;
        self.dc = 0.0;
        self.idle_silent = true;
    }

    /// 清空延迟线与滤波器状态。
    pub fn reset(&mut self) {
        let len = self.buf.len();
        self.buf[..len].fill(0.0);
        self.index = 0;
        self.damp_state = 0.0;
        self.dc = 0.0;
        self.idle_silent = true;
    }

    /// 是否已经过 [`Self::prepare`]。
    #[must_use]
    pub fn is_prepared(&self) -> bool {
        !self.buf.is_empty()
    }

    /// 调音：`freq` 是梳的音高（Hz），`resonance`（0..1）是反馈量。
    ///
    /// **长度可以随时改**：读抽头与写头之间的距离就是 `len`，而写头按缓冲**容量**
    /// 回绕 ⇒ 抽头读到的永远是"`len` 帧之前写进去的那个样本"，与上一次用的是哪个长度
    /// 无关。因此这里**不需要**清线，也**不清**（线里已有的尾巴是谐振器的状态，换长度
    /// 不擦掉它）。见模块文档「延迟长度变更」。
    pub fn tune(&mut self, sample_rate: f32, freq: f32, resonance: f32) {
        let sample_rate = crate::math::sanitise_sample_rate(sample_rate);
        let freq = if freq.is_finite() {
            freq.clamp(MIN_FREQ_HZ, sample_rate * 0.45)
        } else {
            MIN_FREQ_HZ
        };
        let resonance = if resonance.is_finite() {
            resonance.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let len = (sample_rate / freq).round() as usize;
        self.len = len.clamp(2, self.buf.len().max(2));
        // 0.98 是纯梳状的稳定极限；阻尼把它压在下面。
        self.feedback = (resonance * 0.96).min(0.96);
        self.damp = 0.15 + resonance * 0.5;
    }

    /// 当前反馈量。
    #[must_use]
    pub const fn feedback(&self) -> f32 {
        self.feedback
    }

    /// 当前阻尼系数。
    #[must_use]
    pub const fn damp(&self) -> f32 {
        self.damp
    }

    /// 当前延迟长度（样本）。
    #[must_use]
    pub const fn delay_samples(&self) -> usize {
        self.len
    }

    /// 缓冲**容量**（样本）：写头按它回绕，读抽头距离 `len` 不得超过它。
    #[must_use]
    pub fn buffer_len(&self) -> usize {
        self.buf.len()
    }

    /// 原地处理一个块：延迟输出写入 `out`。
    ///
    /// 长度取 `input`/`out` 的较短者；未准备时直通（输出保持原样）。
    ///
    /// 读抽头在写头**之前** `len` 帧处，写头按缓冲**容量**回绕 ⇒ 换长度既不清线，
    /// 也不重放线外的旧音频（见模块文档「延迟长度变更」）。
    #[inline]
    pub fn process(&mut self, input: &[f32], out: &mut [f32]) {
        if !self.is_prepared() {
            return;
        }
        let n = input.len().min(out.len());
        if n == 0 {
            return;
        }
        if self.idle_silent {
            if input[..n].iter().all(|&s| s.to_bits() == 0) {
                out[..n].fill(0.0);
                let cap = self.buf.len();
                self.index = (self.index + n) % cap;
                return;
            }
            self.idle_silent = false;
        }
        let len = self.len.max(2);
        let capacity = self.buf.len();
        debug_assert!(len <= capacity, "读抽头距离不得超过缓冲容量");
        let damp = self.damp;
        let one_minus_damp = 1.0 - damp;
        let feedback = self.feedback;
        let mut damp_state = self.damp_state;
        let mut dc = self.dc;
        let mut index = self.index;
        let buf = self.buf.as_mut_slice();
        for (&raw, slot) in input[..n].iter().zip(&mut out[..n]) {
            // 入口守卫：非有限样本一旦写进环就被 `feedback ≤ 0.96` 永久留下，
            // 隔直与阻尼状态也被污染 ⇒ 就地回落成 `0.0`。有限样本逐位不变。
            let sample = finite_or_zero(raw);
            // 抽头 = 写头往前走 `len` 帧的位置（往回退 `len`，越过零点就绕到容量尾部）。
            let read = if index >= len {
                index - len
            } else {
                index + capacity - len
            };
            let delayed = buf[read];
            // 带阻尼的反馈：环内的一极点低通；清零次正规数（< f32::MIN_POSITIVE，-758 dBFS）避免衰减尾退化。
            let ds = delayed * one_minus_damp + damp_state * damp;
            damp_state = if ds.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                ds
            };
            // 输入端轻微隔直：梳状在直流处是单位增益，没有这一步的话，
            // 带直流偏移的音色会把环路越推越高。
            let next_dc = dc + (sample - dc) * 0.0005;
            dc = if next_dc.abs() < f32::MIN_POSITIVE {
                0.0
            } else {
                next_dc
            };
            let x = sample - dc;
            let w = x + damp_state * feedback;
            buf[index] = if w.abs() < f32::MIN_POSITIVE { 0.0 } else { w };
            index += 1;
            if index >= capacity {
                index = 0;
            }
            *slot = delayed;
        }
        self.damp_state = damp_state;
        self.dc = dc;
        self.index = index;
    }
}

impl Default for CombFilter {
    fn default() -> Self {
        Self::new()
    }
}
