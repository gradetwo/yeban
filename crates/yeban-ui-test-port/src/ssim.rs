//! SSIM（结构相似性）—— `[UI-MCP-003]` 的"SSIM ≥ 0.98"判据。

use crate::image::{LumaImage, Rgb8Image, Size};

/// `[UI-MCP-003]` 的默认判据阈值（UI/UX §12.5 原文："SSIM ≥ 0.98"）。
pub const SSIM_THRESHOLD: f64 = 0.98;

/// SSIM 的窗口边长（见模块文档的口径表）。
pub const WINDOW_SIZE: u32 = 7;

/// 稳定常数 `C1 = (K1 · L)²`，`K1 = 0.01`，`L = 255`。
pub const C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
/// 稳定常数 `C2 = (K2 · L)²`，`K2 = 0.03`，`L = 255`。
pub const C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);

/// SSIM 无法计算时的原因（一律报错，不返回"看起来差不多"的默认值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsimError {
    /// 两张图尺寸不同 —— 尺寸本身就是视觉回归，必须先修尺寸再谈相似度。
    SizeMismatch {
        /// 左图尺寸。
        left: Size,
        /// 右图尺寸。
        right: Size,
    },
    /// 图像比 SSIM 窗口还小，valid 卷积没有任何一个窗口。
    TooSmall {
        /// 触发失败的尺寸。
        size: Size,
        /// 需要的窗口边长。
        window: u32,
    },
}

impl core::fmt::Display for SsimError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::SizeMismatch { left, right } => write!(
                f,
                "SSIM 要求尺寸一致: 左 {}x{}, 右 {}x{}",
                left.width, left.height, right.width, right.height
            ),
            Self::TooSmall { size, window } => write!(
                f,
                "SSIM 窗口 {window}x{window} 大于图像 {}x{}; 请缩小窗口或放大截图",
                size.width, size.height
            ),
        }
    }
}

impl core::error::Error for SsimError {}

/// 比对结论。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Verdict {
    /// 实测 SSIM。
    pub score: f64,
    /// 使用的阈值。
    pub threshold: f64,
    /// 是否通过。
    pub passed: bool,
}

impl Verdict {
    /// 用默认阈值（[`SSIM_THRESHOLD`]）判定。
    #[must_use]
    pub fn with_default_threshold(score: f64) -> Self {
        Self::with_threshold(score, SSIM_THRESHOLD)
    }

    /// 用显式阈值判定。
    #[must_use]
    pub fn with_threshold(score: f64, threshold: f64) -> Self {
        Self {
            score,
            threshold,
            passed: score >= threshold,
        }
    }
}

impl core::fmt::Display for Verdict {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "SSIM {:.6} vs 阈值 {:.2} => {}",
            self.score,
            self.threshold,
            if self.passed { "通过" } else { "不通过" }
        )
    }
}

/// 对两张 RGB8 图像求 mean SSIM（自动转灰度）。
pub fn ssim(left: &Rgb8Image, right: &Rgb8Image) -> Result<f64, SsimError> {
    if left.size() != right.size() {
        return Err(SsimError::SizeMismatch {
            left: left.size(),
            right: right.size(),
        });
    }
    ssim_luma(&left.to_luma(), &right.to_luma())
}

/// 比 [`ssim`] 多一步默认阈值判定。
pub fn compare(left: &Rgb8Image, right: &Rgb8Image) -> Result<Verdict, SsimError> {
    ssim(left, right).map(Verdict::with_default_threshold)
}

/// 对两张亮度图求 mean SSIM。
pub fn ssim_luma(left: &LumaImage, right: &LumaImage) -> Result<f64, SsimError> {
    let size = left.size();
    if size != right.size() {
        return Err(SsimError::SizeMismatch {
            left: size,
            right: right.size(),
        });
    }
    let n = WINDOW_SIZE;
    if size.width < n || size.height < n {
        return Err(SsimError::TooSmall { size, window: n });
    }
    let width = size.width as usize;
    let height = size.height as usize;
    let window = n as usize;
    let count = (window * window) as f64;

    let a = left.data();
    let b = right.data();

    let mut col = vec![[0.0f64; 5]; width];
    let accumulate = |col: &mut [[f64; 5]], row: usize, sign: f64| {
        let base = row * width;
        for (x, slot) in col.iter_mut().enumerate() {
            let va = a[base + x];
            let vb = b[base + x];
            slot[0] += sign * va;
            slot[1] += sign * va * va;
            slot[2] += sign * vb;
            slot[3] += sign * vb * vb;
            slot[4] += sign * va * vb;
        }
    };
    for row in 0..window {
        accumulate(&mut col, row, 1.0);
    }

    let mut total = 0.0f64;
    let mut windows = 0u64;
    for top in 0..=(height - window) {
        let mut sum = [0.0f64; 5];
        for slot in &col[..window] {
            for k in 0..5 {
                sum[k] += slot[k];
            }
        }
        for x0 in 0..=(width - window) {
            if x0 > 0 {
                let entering = &col[x0 + window - 1];
                let leaving = &col[x0 - 1];
                for k in 0..5 {
                    sum[k] += entering[k] - leaving[k];
                }
            }
            let mu_x = sum[0] / count;
            let mu_y = sum[2] / count;
            let var_x = sum[1] / count - mu_x * mu_x;
            let var_y = sum[3] / count - mu_y * mu_y;
            let cov = sum[4] / count - mu_x * mu_y;
            let numerator = (2.0 * mu_x * mu_y + C1) * (2.0 * cov + C2);
            let denominator = (mu_x * mu_x + mu_y * mu_y + C1) * (var_x + var_y + C2);
            total += numerator / denominator;
            windows += 1;
        }
        if top + window < height {
            accumulate(&mut col, top + window, 1.0);
            accumulate(&mut col, top, -1.0);
        }
    }

    Ok(total / windows as f64)
}
