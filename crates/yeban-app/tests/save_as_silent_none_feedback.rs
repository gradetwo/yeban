//! T-FIX-2016162 回归：另存为（Save As）对话框未返回路径时必须当场给出
//! 可见反馈（保存格 + toast），不能静默。
//!
//! 修复前：`on_save_project_as` 对 `choose_save` 返回的 `None` 只做
//! `some_or_return!` 就静默返回——保存格、toast、日志全无变化，用户以为
//! “另存为”根本没被收到。`None` 既可能是用户取消，也可能是当前环境根本
//! 没有可用的文件对话框（无头 Linux 上 rfd 的 portal/zenity 双后端都不可
//! 用，`save_file()` 毫秒级直接返回 `None`，对话框从未出现）；两种情况
//! 都必须响亮。T-FIX-2016081 只修了 Ctrl+S 臂，本单补 Save As 臂。

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::DecliningPicker;

use yeban_app::bridge::ViewState;
use yeban_app::file_picker::{FilePicker, NoPicker};
use yeban_app::host::{self, SaveStatus};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn wired_window(picker: Rc<dyn FilePicker>) -> LivePort<MainWindow> {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = port.ui();

    let session = UndoSession::open("save-as-silent-none", "ui-test", project.clone(), 1)
        .expect("测试工程必须能开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_save(
        ui,
        SaveStatus {
            target: None,
            project: yeban_app::undo::SharedProject::new(project),
        },
        Some(Rc::clone(&undo)),
        picker,
        None,
    );
    port
}

#[test]
fn save_as_with_declining_picker_reports_cancelled() {
    let port = wired_window(Rc::new(DecliningPicker));
    let ui = port.ui();

    ui.invoke_save_project_as();
    assert!(
        ui.get_save_status().contains("另存为已取消"),
        "保存格必须当场说明另存为未完成，实测：{}",
        ui.get_save_status()
    );
    assert!(!ui.get_save_succeeded(), "未落盘时保存格不得显示已保存");
    assert!(
        ui.get_show_floating_toast(),
        "必须弹出 toast 告诉用户另存为没有完成"
    );
    assert!(
        ui.get_toast_message().contains("另存为已取消"),
        "toast 必须说明另存为已取消，实测：{}",
        ui.get_toast_message()
    );
}

#[test]
fn save_as_with_no_dialog_reports_failure() {
    let port = wired_window(Rc::new(NoPicker));
    let ui = port.ui();

    ui.invoke_save_project_as();
    assert!(
        ui.get_save_status().contains("另存为失败"),
        "没有可用对话框时保存格必须当场说明另存为失败，实测：{}",
        ui.get_save_status()
    );
    assert!(!ui.get_save_succeeded(), "未落盘时保存格不得显示已保存");
    assert!(
        ui.get_show_floating_toast(),
        "必须弹出 toast 告诉用户另存为没有完成"
    );
    assert!(
        ui.get_toast_message().contains("没有可用的文件对话框"),
        "toast 必须说明没有可用的文件对话框，实测：{}",
        ui.get_toast_message()
    );
}
