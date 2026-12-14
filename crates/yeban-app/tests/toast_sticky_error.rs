//! T-FIX-2019495 判据钉：错误 toast 粘性（审计 T-AUDIT-20261213-221 B3）。
//!
//! 三条钉：
//! 1. 未关闭的错误 toast 不被 info 覆盖，且 info 不丢——进待补显槽；
//! 2. × 关闭（`dismiss-toast`）后，被挡下的 info 补显；
//! 3. 错误覆盖错误（后一条替换前一条）。
//!
//! 无头 Tier-1 软件光栅化 + 真实 MainWindow，判据落在 UI 属性上。
//!
//! 运行：`cargo test -p yeban-app --features ui-test-port --test toast_sticky_error`

#![cfg(feature = "ui-test-port")]

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::toast;
use yeban_app::ui::MainWindow;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::{LivePort, Size};

fn build_ui() -> LivePort<MainWindow> {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    LivePort::new(Size::new(1280, 800), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口")
}

#[test]
fn error_toast_is_not_overwritten_by_info() {
    let port = build_ui();
    let ui = port.ui();
    toast::notify(ui, "磁盘已满，保存失败", true);
    assert!(ui.get_toast_is_error());
    assert_eq!(ui.get_toast_message().as_str(), "磁盘已满，保存失败");

    toast::notify(ui, "已自动保存", false);
    assert!(ui.get_toast_is_error(), "错误态必须保持");
    assert_eq!(
        ui.get_toast_message().as_str(),
        "磁盘已满，保存失败",
        "info 不得覆盖未关闭的错误 toast"
    );
    assert_eq!(
        ui.get_toast_pending_info().as_str(),
        "已自动保存",
        "被挡下的 info 必须留痕，不得静默丢弃"
    );
}

#[test]
fn dismissed_error_replays_pending_info() {
    let port = build_ui();
    let ui = port.ui();
    toast::notify(ui, "磁盘已满，保存失败", true);
    toast::notify(ui, "已自动保存", false);
    ui.invoke_dismiss_toast();
    assert!(!ui.get_toast_is_error());
    assert_eq!(
        ui.get_toast_message().as_str(),
        "已自动保存",
        "× 关闭错误后应补显被挡下的最新一条 info"
    );
    assert_eq!(ui.get_toast_pending_info().as_str(), "");
}

#[test]
fn error_overrides_error() {
    let port = build_ui();
    let ui = port.ui();
    toast::notify(ui, "第一次失败", true);
    toast::notify(ui, "第二次失败", true);
    assert!(ui.get_toast_is_error());
    assert_eq!(ui.get_toast_message().as_str(), "第二次失败");
}

#[test]
fn info_shows_normally_without_sticky_error() {
    let port = build_ui();
    let ui = port.ui();
    toast::notify(ui, "已保存", false);
    assert!(!ui.get_toast_is_error());
    assert_eq!(ui.get_toast_message().as_str(), "已保存");
}
