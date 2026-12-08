//! 编码器前置延迟／尾部填充的**唯一裁剪区间口径**。

/// 编码器前置延迟／尾部填充的裁剪区间 `[from, to)`（帧）。
#[must_use]
pub fn trim_span(frames: u64, delay: Option<u32>, padding: Option<u32>) -> Option<(u64, u64)> {
    let from = u64::from(delay.unwrap_or(0)).min(frames);
    let to = frames.saturating_sub(u64::from(padding.unwrap_or(0)));
    if from >= to { None } else { Some((from, to)) }
}
