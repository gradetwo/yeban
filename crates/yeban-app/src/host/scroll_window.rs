//! T-FIX-2020386：安排区横向平移的纯窗口/合帧逻辑（不依赖 Slint，可单测）。

/// 把「绝对小节索引 % step == 0」的可见倍数窗口压成
/// 「首个绝对小节 + 个数」，供 Slint 仅实例化可见标签/网格线。
/// 返回 `(first, count)`；空范围返回 `(first, 0)`。
#[must_use]
pub(crate) fn visible_bar_multiple_window(start: i32, count: i32, step: i32) -> (i32, i32) {
    if count <= 0 {
        return (0, 0);
    }
    let start = start.max(0);
    let step = step.max(1);
    let rem = start % step;
    let first = start.saturating_add(if rem == 0 { 0 } else { step - rem });
    let end = start.saturating_add(count);
    if first >= end {
        (first, 0)
    } else {
        (first, (end - 1 - first) / step + 1)
    }
}

/// 横向滚动条拖动按帧合并——同一事件循环回合内只保留最新目标，
/// 首次 pointermove 启动 one-shot 定时器，后续事件只覆盖待提交值。
#[derive(Default)]
pub(super) struct HScrollDragCoalescer {
    pub(super) pending: Option<f32>,
}

impl HScrollDragCoalescer {
    /// 记录最新目标；返回 `true` 表示调用方应启动合并定时器。
    pub(super) fn push(&mut self, target: f32) -> bool {
        let arm = self.pending.is_none();
        self.pending = Some(target);
        arm
    }

    pub(super) fn take(&mut self) -> Option<f32> {
        self.pending.take()
    }
}
