//! **T-FIX-2013973（审计 582 B-01 补件）**：F7 直达控制台「钢琴卷帘」页签
//! 必须在**下琴台收起态**把下琴台展开。
//!
//! 修前形状：`Action::SelectConsoleTab{index:0}` 的宿主臂只写 `console-tab`，
//! 不写 `show-lower-dock` ⇒ 收起态按 F7 界面无任何可见变化（任务单实测）。
//!
//! 判据走产品键路：`MainWindow::invoke_key_action("\u{f70a}", …)` → `input.rs`
//! 的 `resolve_logical` → `host::apply_action`，⛔ 不直接调宿主臂或私写属性。

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveUi, LiveWiringOptions, build_live_ui_with};
use yeban_ui_test_port::port::Permission;

fn collapsed_window() -> LiveUi {
    let project = yeban_model::samples::filled_project();
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: None,
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    // 夹具先把下琴台收起来，并把页签停在非 0（否则 F7 的"展开"被默认态掩盖）。
    ui.ui().set_show_lower_dock(false);
    ui.ui().set_console_tab(2);
    assert!(!ui.ui().get_show_lower_dock(), "前提：下琴台必须先是收起态");
    assert_eq!(ui.ui().get_console_tab(), 2, "前提：页签必须不在钢琴卷帘");
    ui
}

fn press(ui: &LiveUi, text: &str) -> bool {
    ui.ui()
        .invoke_key_action(text.into(), false, false, false, false)
}

#[test]
fn f7_expands_the_collapsed_lower_dock_and_selects_piano_roll() {
    let ui = collapsed_window();
    assert!(
        press(&ui, "\u{f70a}"),
        "F7 必须被键路消费（修前也消费，但只切页签）"
    );
    assert!(
        ui.ui().get_show_lower_dock(),
        "F7 之后下琴台必须展开（修前 false ⇒ 本判据红）"
    );
    assert_eq!(ui.ui().get_console_tab(), 0, "F7 必须落到钢琴卷帘页签");
}

#[test]
fn sibling_console_tab_shortcuts_expand_the_same_collapsed_dock() {
    // Slint 平台每个测试进程只能初始化一次 ⇒ 复用同一台窗口，逐轮把前提拨回收起态。
    let ui = collapsed_window();
    for (text, tab, label) in [("\u{f70b}", 1, "F8 混音台"), ("\u{f70c}", 2, "F9 设备机架")]
    {
        ui.ui().set_show_lower_dock(false);
        ui.ui().set_console_tab(2);
        assert!(press(&ui, text), "{label} 必须被键路消费");
        assert!(
            ui.ui().get_show_lower_dock(),
            "{label} 在收起态也必须展开同一条下琴台（与 F7 同解）"
        );
        assert_eq!(ui.ui().get_console_tab(), tab, "{label} 页签落点");
    }
}
