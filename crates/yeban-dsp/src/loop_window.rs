//! 循环点微平滑窗：64 点升余弦。[ARCH-DSP-001]
//!
//! **本模块是新写的**（来源库没有对应实现；规范 §3.3 给了公式，但没有给代码）。
//!
//! 规范 §3.3 原文："循环点微平滑窗：在小节末端应用 64 采样点升余弦微窗，
//! 消除采样波形不连续产生的杂音"：
//!
//! ```text
//! w(n) = ½ · [1 − cos(π·n / (N − 1))],   n ∈ [0, N−1],  N = 64
//! ```
//!
//! ## 这条曲线是什么形状（以及为什么"两端都为 0"是另一条曲线）
//!
//! 上式是**半余弦斜坡**：`w(0) = 0`、`w(N−1) = 1`、`w(N/2) = 0.5`，单调递增。
//! 它描述的是"从循环点起把信号从小淡入到满"。
//!
//! 它与对称 Hann 窗 `½[1 − cos(2πn/(N−1))]`（两端为 0、中间为 1）**不是同一条曲线**。
//! 循环接缝要真正无跳变，需要的是**一对互补的窗**：尾部用 `w` 的镜像淡出
//! （最后一个样本乘以 `w(0) = 0`），头部用 `w` 淡入（第一个样本乘以 `w(0) = 0`）。
//! 由于 `w(n) + w(N−1−n) ≡ 1`，这对窗的能量互补且接缝两侧都是 0。
//! [`LoopWindow::fade_in`] 与 [`LoopWindow::fade_out`] 实现的正是这一对。
//!
//! 该差异已登记在 `docs/ledger/dsp-core-provenance.md` §5（任务书示例判据写成
//! "两端为 0、中点为 1"，那是 2π 的 Hann 窗，与任务书自己给的公式及规范 §3.3 冲突）。
//!
//! 本模块无堆分配（表在构造期算好）、无全局状态 [ARCH-RT-001]。

/// 循环微平滑窗的长度（采样点），规范钉死为 64 [ARCH-DSP-001]。
pub const LOOP_WINDOW_LEN: usize = 64;

/// 按规范公式直接求 `w(index)`（不做表查）。
///
/// `index >= N` 会被钳到 `N − 1`，因此这是一个**全定义**函数：实时路径上
/// 越界参数不会 panic。
#[inline]
#[must_use]
pub fn raised_cosine(index: usize) -> f32 {
    let last = LOOP_WINDOW_LEN - 1;
    let position = index.min(last) as f32 / last as f32;
    let angle = core::f32::consts::PI * position;
    0.5 * (1.0 - libm::cosf(angle))
}

/// 64 点升余弦循环微平滑窗（值在构造期算好，之后只读）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoopWindow {
    values: [f32; LOOP_WINDOW_LEN],
}

impl LoopWindow {
    /// 按规范公式构造窗表。
    #[must_use]
    pub fn new() -> Self {
        let mut values = [0.0f32; LOOP_WINDOW_LEN];
        for (index, slot) in values.iter_mut().enumerate() {
            *slot = raised_cosine(index);
        }
        Self { values }
    }

    /// 窗长（恒为 [`LOOP_WINDOW_LEN`]）。
    #[must_use]
    pub const fn len(&self) -> usize {
        LOOP_WINDOW_LEN
    }

    /// 该窗永远非空（宏 `clippy::len_without_is_empty` 要求成对出现）。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        false
    }

    /// 只读窗表。
    #[must_use]
    pub const fn values(&self) -> &[f32; LOOP_WINDOW_LEN] {
        &self.values
    }

    /// 取第 `index` 个系数（越界钳制，绝不 panic）。
    #[must_use]
    pub fn at(&self, index: usize) -> f32 {
        self.values[index.min(LOOP_WINDOW_LEN - 1)]
    }

    /// 把块的**开头** `min(N, len)` 个样本乘上升窗 `w(0..k)`。
    ///
    /// 块长小于 [`LOOP_WINDOW_LEN`] 时淡入无法完成（最后一个样本仍非满值）；
    /// 调用方应保证块长 ≥ 64，否则这里只做它能做的那部分。
    pub fn fade_in(&self, block: &mut [f32]) {
        let count = block.len().min(LOOP_WINDOW_LEN);
        for (sample, gain) in block.iter_mut().zip(self.values.iter()).take(count) {
            *sample *= gain;
        }
    }

    /// 把块的**结尾** `min(N, len)` 个样本乘上降窗：`w(k−1), …, w(1), w(0)`。
    ///
    /// 最后一个样本乘以 `w(0) = 0`，因此循环回绕到块首时两侧都是 0。
    /// 块长小于 [`LOOP_WINDOW_LEN`] 时用该前缀的逆序，淡出仍然**以 0 结束**。
    pub fn fade_out(&self, block: &mut [f32]) {
        let count = block.len().min(LOOP_WINDOW_LEN);
        if count == 0 {
            return;
        }
        let start = block.len() - count;
        for (sample, gain) in block[start..]
            .iter_mut()
            .zip(self.values[..count].iter().rev())
        {
            *sample *= gain;
        }
    }
}

impl Default for LoopWindow {
    fn default() -> Self {
        Self::new()
    }
}
