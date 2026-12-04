//! T-FIX-2005328：`X` 必须按注册表 `ToggleMixer` 的语义**切换**，而不是只单向打开。
//!
//! 红对照（修复前）：`X` 只写 `console-tab = 1`，混音台已显示时再按一次什么都不发生；
//! 真机读数 T-WIN-VAL-20261203-18 的「X 在混音台已打开时不能切换关闭」。
//!
//! 判据口径：走宿主唯一键路（`host::wire_keys` → `invoke_key_action`），只读
//! `.slint` 的两个公开属性（`console-tab` / `show-lower-dock`），⛔ 不碰私有状态。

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

fn press_x(port: &LivePort<yeban_app::ui::MainWindow>) -> bool {
    port.ui()
        .invoke_key_action("x".into(), false, false, false, false)
}

#[test]
fn x_toggles_the_mixer_dock_instead_of_only_opening_it() {
    let port = open_window();
    let ui = port.ui();

    // ① 基线：卷帘页、下琴台默认可见。
    assert_eq!(ui.get_console_tab(), 0, "演示窗口默认在钢琴卷帘页");
    assert!(ui.get_show_lower_dock(), "下琴台默认可见");

    // ② 第一次 X：打开混音台（下琴台可见 + tab 1）。
    assert!(press_x(&port), "X 必须被宿主消费");
    assert_eq!(ui.get_console_tab(), 1, "X 必须落到混音台页");
    assert!(ui.get_show_lower_dock(), "打开混音台必须让下琴台可见");

    // ③ 第二次 X：切换关闭 —— 这就是修复前缺失的一半。
    assert!(press_x(&port), "X 必须被宿主消费");
    assert!(!ui.get_show_lower_dock(), "混音台已显示时 X 必须收起下琴台");

    // ④ 第三次 X：重新打开混音台，并保证它落在混音台页（不是别的 tab）。
    assert!(press_x(&port), "X 必须被宿主消费");
    assert!(ui.get_show_lower_dock(), "再按一次 X 必须重新显示下琴台");
    assert_eq!(ui.get_console_tab(), 1, "重新打开必须回到混音台页");
}

#[test]
fn x_opens_the_mixer_when_the_dock_is_collapsed_on_another_tab() {
    let port = open_window();
    let ui = port.ui();

    // 下琴台收起、且当前停在设备机架页 ⇒ X 必须打开混音台，而不是"因为 tab != 1 而不动"。
    ui.set_show_lower_dock(false);
    ui.set_console_tab(2);
    assert!(press_x(&port), "X 必须被宿主消费");
    assert!(ui.get_show_lower_dock(), "下琴台收起时 X 必须重新展开");
    assert_eq!(ui.get_console_tab(), 1, "X 必须落到混音台页");
}
