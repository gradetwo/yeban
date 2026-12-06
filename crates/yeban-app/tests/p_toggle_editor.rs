//! T-FIX-2006901：`P` 必须像 `X` 一样是真正的 Toggle：
//! 钢琴卷帘正显示（lower dock 可见且 tab 0）⇒ 收起；否则切到 tab 0 并展开。
//!
//! 红对照（修复前）：`Action::ToggleEditor` 只写 `console-tab = 0`，不写
//! `show-lower-dock`，所以底部控制台收起时按 P 屏幕无变化，展开时按 P 也不会收起。
//!
//! 判据口径：只走宿主唯一键路与 `.slint` 的公开属性，⛔ 不碰私有状态。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

fn open_window() -> LivePort<yeban_app::ui::MainWindow> {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 0)
    })
    .expect("Tier-1 平台");
    host::wire_trigger_shortcut(port.ui());
    host::wire_keys(
        port.ui(),
        Rc::new(RefCell::new(Default::default())),
        None,
        None,
        None,
    );
    port
}

fn press_p(port: &LivePort<yeban_app::ui::MainWindow>) -> bool {
    port.ui()
        .invoke_key_action("p".into(), false, false, false, false)
}

#[test]
fn p_toggles_the_editor_dock_instead_of_only_switching_tab() {
    let port = open_window();
    let ui = port.ui();

    // ① 基线：卷帘页、下琴台默认可见。
    assert_eq!(ui.get_console_tab(), 0, "演示窗口默认在钢琴卷帘页");
    assert!(ui.get_show_lower_dock(), "下琴台默认可见");

    // ② 卷帘正显示时按 P：收起下琴台。
    assert!(press_p(&port), "P 必须被宿主消费");
    assert!(!ui.get_show_lower_dock(), "卷帘已显示时 P 必须收起下琴台");

    // ③ 再按 P：重新展开，并保证落回钢琴卷帘页。
    assert!(press_p(&port), "P 必须被宿主消费");
    assert!(ui.get_show_lower_dock(), "收起后按 P 必须重新展开下琴台");
    assert_eq!(ui.get_console_tab(), 0, "重新展开必须回到钢琴卷帘页");
}

#[test]
fn p_opens_the_editor_when_the_dock_is_collapsed_on_another_tab() {
    let port = open_window();
    let ui = port.ui();

    // 下琴台收起、且当前停在设备机架页 ⇒ P 必须展开并落到卷帘页。
    ui.set_show_lower_dock(false);
    ui.set_console_tab(2);
    assert!(press_p(&port), "P 必须被宿主消费");
    assert!(ui.get_show_lower_dock(), "下琴台收起时 P 必须重新展开");
    assert_eq!(ui.get_console_tab(), 0, "P 必须落到钢琴卷帘页");
}
