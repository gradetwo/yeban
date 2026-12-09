//! T-FIX-2016081 回归：无磁盘落点的工程按 Ctrl+S，对话框未返回路径时必须当场
//! 给出可见反馈（保存格 + toast），不能静默。
//!
//! 修复前：按键被快捷键层接住（`invoke_key_action` 返回 true），但保存格与
//! toast 全无变化——用户以为 Ctrl+S 根本没被收到。修复后：保存格写明
//! “保存已取消”，并弹出 toast。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::file_picker::{FilePicker, PickerRequest};
use yeban_app::host::{self, SaveStatus};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

/// 对话框能弹（`can_prompt() = true`）但永远不返回路径——复现无头 Linux 上
/// rfd 双后端（portal/zenity）均不可用时的行为：`save_file()` 瞬间返回 `None`。
struct DecliningPicker;

impl FilePicker for DecliningPicker {
    fn choose_open(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }

    fn choose_save(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }
}

#[test]
fn ctrl_s_on_untitled_project_with_no_dialog_reports_cancelled() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = port.ui();

    let session = UndoSession::open("ctrl-s-no-target", "ui-test", project.clone(), 1)
        .expect("测试工程必须能开会话");
    let undo = Rc::new(UndoPort::new(session));
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(ui, Rc::clone(&context), Some(Rc::clone(&undo)), None, None);
    host::wire_save(
        ui,
        SaveStatus {
            target: None,
            project: Rc::new(RefCell::new(project)),
        },
        None,
        Rc::new(DecliningPicker),
        None,
    );

    let handled = ui.invoke_key_action("s".into(), false, true, false, false);
    assert!(handled, "Ctrl+S 必须被快捷键层接住");
    assert!(
        ui.get_save_status().contains("保存已取消"),
        "保存格必须当场说明保存未完成，实测：{}",
        ui.get_save_status()
    );
    assert!(!ui.get_save_succeeded(), "未落盘时保存格不得显示已保存");
    assert!(
        ui.get_show_floating_toast(),
        "必须弹出 toast 告诉用户保存没有完成"
    );
    assert!(
        ui.get_toast_message().contains("保存已取消"),
        "toast 必须说明保存已取消，实测：{}",
        ui.get_toast_message()
    );
}
