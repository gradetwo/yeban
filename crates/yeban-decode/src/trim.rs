//! 编码器前置延迟／尾部填充的**唯一裁剪区间口径**。
//!
//! 这一段只做整数算术，因此既能被 `yeban-decode` 的生产路径使用，也能被
//! `yeban-mcp/verify/render_pure.rs` 用裸 `rustc --test` 直接 `#[path]` 引入执行
//! （那条验证链刻意不依赖 symphonia/rubato）。

/// 编码器前置延迟／尾部填充的裁剪区间 `[from, to)`（帧）。
///
/// 口径：`from = min(delay, frames)`、`to = frames - min(padding, frames)`；
/// `from >= to` 时返回 `None`（整段都被裁掉 —— 调用方必须响亮报错，而不是渲染静音）。
/// 无延迟/填充（`None` 或 `0`）时返回 `Some((0, frames))`；`frames == 0` 返回 `None`。
///
/// `dwEnd` 一类**含端点**的上界不属于这里：本函数只接收已经换算成半开帧数的
/// 容器数值，避免把"含/不含端点"的差异混进裁剪口径。
#[must_use]
pub fn trim_span(frames: u64, delay: Option<u32>, padding: Option<u32>) -> Option<(u64, u64)> {
    let from = u64::from(delay.unwrap_or(0)).min(frames);
    let to = frames.saturating_sub(u64::from(padding.unwrap_or(0)));
    if from >= to { None } else { Some((from, to)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_span_handles_delay_padding_and_overclaims() {
        assert_eq!(trim_span(1_000, None, None), Some((0, 1_000)));
        assert_eq!(trim_span(1_000, Some(0), Some(0)), Some((0, 1_000)));
        assert_eq!(trim_span(1_000, Some(64), Some(32)), Some((64, 968)));
        // 声明比总帧数还大：夹住，不 panic，也不产生反向区间。
        assert_eq!(trim_span(100, Some(1_000), None), None);
        assert_eq!(trim_span(100, Some(40), Some(1_000)), None);
        assert_eq!(trim_span(0, None, None), None);
        // 恰好剩 1 帧仍然保留。
        assert_eq!(trim_span(100, Some(99), Some(0)), Some((99, 100)));
    }
}
