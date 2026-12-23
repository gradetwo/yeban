//! 回归判据：快捷键速查 / 原生预设库 / 插件与 ARA 三个模态打开后必须把键盘焦点
//! 送进各自的 FocusScope 陷阱——Esc 关闭模态，按键不再漏回背景快捷键层。

use slint::ComponentHandle as _;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{KeyCode, Permission, Size, UiTestPort};

#[test]
fn modal_dialogs_focus_trap_and_close_on_escape() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("工程投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");

    let weak = port.ui().as_weak();
    port.ui().on_help_shortcuts_close(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_help_shortcuts_open(false);
        }
    });
    let weak = port.ui().as_weak();
    port.ui().on_plugin_close(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_plugin_panel_open(false);
        }
    });

    // 1) 快捷键速查：走真实打开入口，Esc 必须关闭。
    yeban_app::help::open_shortcuts(port.ui());
    assert!(port.ui().get_help_shortcuts_open(), "快捷键速查已打开");
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("刷新控件树");
    port.dispatch_key_press(KeyCode::Escape).expect("注入 Esc");
    assert!(
        !port.ui().get_help_shortcuts_open(),
        "快捷键速查按 Esc 必须关闭（回归：batch158 focus-trap 未显式取焦）"
    );

    // 2) 原生预设库：显式取焦后 Esc 必须关闭。
    port.ui().set_preset_library_open(true);
    port.ui().invoke_focus_preset_library_dialog();
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("刷新控件树");
    port.dispatch_key_press(KeyCode::Escape).expect("注入 Esc");
    assert!(
        !port.ui().get_preset_library_open(),
        "原生预设库按 Esc 必须关闭"
    );

    // 3) 插件与 ARA：显式取焦后 Esc 必须关闭。
    port.ui().set_plugin_panel_open(true);
    port.ui().invoke_focus_plugin_panel_dialog();
    port.window().request_redraw();
    let _ = port.refresh_tree(None).expect("刷新控件树");
    port.dispatch_key_press(KeyCode::Escape).expect("注入 Esc");
    assert!(
        !port.ui().get_plugin_panel_open(),
        "插件与 ARA 面板按 Esc 必须关闭"
    );
}
