//! T-FIX-2019564 回归（2019541 P6/P7）：启动选择器关闭后键盘焦点必须回到
//! 快捷键层——新建工程后按 2 切铅笔、Ctrl+S 保存都得有人接收；工具激活
//! 必须有文字回执（铅笔明示单击落音），不能无声无息。

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::DecliningPicker;

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, SaveStatus};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

#[test]
fn closing_startup_chooser_returns_keyboard_to_shortcut_layer() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = port.ui();

    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(ui, Rc::clone(&context), None, None, None);
    host::wire_tool_select(ui, None);
    host::wire_save(
        ui,
        SaveStatus {
            target: None,
            project: yeban_app::undo::SharedProject::new(project),
        },
        None,
        Rc::new(DecliningPicker),
        None,
    );

    // 新建工程路径：选择器打开后经唯一关闭路径关掉，焦点回快捷键层。
    ui.set_startup_chooser_open(true);
    host::close_startup_chooser(ui);
    assert!(!ui.get_startup_chooser_open(), "选择器必须已关闭");
    assert!(
        ui.get_shortcut_layer_focused(),
        "关闭选择器后键盘焦点必须回到快捷键层，否则按 2 / Ctrl+S 无人接收"
    );

    // P6：按 2 切铅笔，高亮状态与文字回执同拍更新。
    let handled = ui.invoke_key_action("2".into(), false, false, false, false);
    assert!(handled, "按 2 必须被快捷键层接住");
    assert_eq!(ui.get_active_tool(), 2, "按 2 后铅笔必须成为当前工具");
    assert!(
        ui.get_roll_edit_status().contains("铅笔工具"),
        "铅笔激活必须有文字回执，实测：{}",
        ui.get_roll_edit_status()
    );
    assert!(
        ui.get_roll_edit_status().contains("单击"),
        "回执必须明示单击落音，实测：{}",
        ui.get_roll_edit_status()
    );

    // P7：Ctrl+S 必须到达保存接线（无落点 + 对话框未返回路径 ⇒ 可见取消反馈）。
    let handled = ui.invoke_key_action(
        "s".into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    );
    assert!(handled, "Ctrl+S 必须被快捷键层接住");
    assert!(
        ui.get_save_status().contains("保存已取消"),
        "Ctrl+S 后保存格必须当场反馈，实测：{}",
        ui.get_save_status()
    );
}
