//! 循环点微平滑窗：64 点升余弦。[ARCH-DSP-001]

/// 循环微平滑窗的长度（采样点），规范钉死为 64 [ARCH-DSP-001]。
pub const LOOP_WINDOW_LEN: usize = 64;

/// 按规范公式直接求 `w(index)`（不做表查）。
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
        static WINDOW: std::sync::OnceLock<[f32; LOOP_WINDOW_LEN]> = std::sync::OnceLock::new();
        let values = *WINDOW.get_or_init(|| core::array::from_fn(raised_cosine));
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
    pub fn fade_in(&self, block: &mut [f32]) {
        let count = block.len().min(LOOP_WINDOW_LEN);
        for (sample, gain) in block.iter_mut().zip(self.values.iter()).take(count) {
            *sample *= gain;
        }
    }

    /// 把块的**结尾** `min(N, len)` 个样本乘上降窗：`w(k−1), …, w(1), w(0)`。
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
