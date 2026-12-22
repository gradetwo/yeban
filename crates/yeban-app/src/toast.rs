//! 单槽 toast 的唯一写入口（T-FIX-2019495 / 审计 T-AUDIT-20261213-221 B3）。
//!
//! 错误 toast 达到 10 秒后由 Slint 定时器自动 `dismiss-toast`（不再永久常驻），
//! 但 `toast-message` 是单槽：info 级写入会直接覆盖未关闭的错误。这里把「谁能覆盖谁」收敛成一条判据
//! （{@link decide}），所有写入点走 {@link notify}，被挡下的 info 不静默丢失：
//! 记进待补显槽，错误关闭后由 Slint 侧 `dismiss-toast` 补显最新一条。

use crate::ui::MainWindow;
use slint::SharedString;

/// 接受 `MainWindow` 及其任意层引用（`&ui` 与 `ui` 在宿主各处并存），
/// 免得每个写入点判断自己手上是值还是引用。
pub trait AsMainWindow {
    /// 取出被包裹的（引用链最内层的）`MainWindow`。
    fn main_window(&self) -> &MainWindow;
}

impl AsMainWindow for MainWindow {
    fn main_window(&self) -> &MainWindow {
        self
    }
}

impl<T: AsMainWindow + ?Sized> AsMainWindow for &T {
    fn main_window(&self) -> &MainWindow {
        (*self).main_window()
    }
}

/// 一次 toast 写入的去向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastDecision {
    /// 直接落到 toast 槽。
    Show,
    /// 让位：未关闭的错误 toast 不被 info 覆盖。
    Defer,
}

/// 唯一判据：错误覆盖错误；未关闭的错误挡下 info（待关闭后补显）；其余照常显示。
pub fn decide(
    current_is_error: bool,
    current_message: &str,
    incoming_is_error: bool,
) -> ToastDecision {
    if incoming_is_error || !current_is_error || current_message.is_empty() {
        ToastDecision::Show
    } else {
        ToastDecision::Defer
    }
}

/// 待补显槽在一次写入后的去向（T-FIX-2019629）：被挡下的 info 记进槽；
/// info 真正显示时槽已无意义，清掉；错误显示（含替换旧错误）保留槽，
/// 待错误关闭后仍补显——新错误不得静默丢弃待补显 info。
pub fn pending_after<'a>(
    decision: ToastDecision,
    incoming_is_error: bool,
    incoming: &'a str,
    pending: &'a str,
) -> &'a str {
    match decision {
        ToastDecision::Defer => incoming,
        ToastDecision::Show if incoming_is_error => pending,
        ToastDecision::Show => "",
    }
}

/// 所有 toast 写入的唯一入口（info 与 error 都走它）。
///
/// 动作按钮与详情的重置只在这里、只在 [`ToastDecision::Show`] 时做
/// （T-FIX-2019629）：调用点不得先清后写——info 被未关闭的错误挡下
/// （Defer）时，可见错误 toast 的动作与详情必须原样保留。需要动作
/// 按钮的调用点在 `notify` 返回后设置（Show 时槽已重置，Defer 时
/// 本就不该给被挡下的 info 挂动作）。
pub fn notify(
    ui: impl AsMainWindow,
    message: impl Into<SharedString>,
    is_error: bool,
) -> ToastDecision {
    let ui = ui.main_window();
    let message = message.into();
    let decision = decide(
        ui.get_toast_is_error(),
        ui.get_toast_message().as_str(),
        is_error,
    );
    let pending = pending_after(
        decision,
        is_error,
        message.as_str(),
        ui.get_toast_pending_info().as_str(),
    )
    .to_owned();
    ui.set_toast_pending_info(pending.into());
    if decision == ToastDecision::Show {
        ui.set_toast_action_visible(false);
        ui.set_toast_action_label(SharedString::default());
        ui.set_toast_action_opens_stems_dir(false);
        ui.set_toast_action_opens_midi_settings(false);
        ui.set_toast_action_copies_details(false);
        ui.set_toast_detail_text(SharedString::default());
        ui.set_toast_message(message);
        ui.set_toast_is_error(is_error);
    }
    decision
}

/// 主动关闭 toast（含错误态）：清槽并把期间被挡下的最新一条 info 补显出来。
pub fn dismiss(ui: impl AsMainWindow) {
    ui.main_window().invoke_dismiss_toast();
}

#[cfg(test)]
mod tests {
    use super::{ToastDecision, decide, pending_after};

    #[test]
    fn error_blocks_info() {
        assert_eq!(decide(true, "磁盘已满", false), ToastDecision::Defer);
    }

    #[test]
    fn error_overrides_error() {
        assert_eq!(decide(true, "磁盘已满", true), ToastDecision::Show);
    }

    #[test]
    fn info_overrides_info() {
        assert_eq!(decide(false, "已保存", false), ToastDecision::Show);
    }

    #[test]
    fn no_sticky_after_error_dismissed() {
        // 错误被 × 关闭后槽为空，info 可正常显示。
        assert_eq!(decide(false, "", false), ToastDecision::Show);
    }

    #[test]
    fn deferred_info_becomes_pending() {
        assert_eq!(
            pending_after(ToastDecision::Defer, false, "已保存", "旧提示"),
            "已保存"
        );
    }

    #[test]
    fn new_error_keeps_pending_info() {
        // 错误 A 显示、info 待补显、新错误 B 替换 A：待补显 info 不丢。
        assert_eq!(
            pending_after(ToastDecision::Show, true, "磁盘已满", "已保存"),
            "已保存"
        );
    }

    #[test]
    fn shown_info_clears_pending() {
        assert_eq!(
            pending_after(ToastDecision::Show, false, "已保存", "旧提示"),
            ""
        );
    }
}
