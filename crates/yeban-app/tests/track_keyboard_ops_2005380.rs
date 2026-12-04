//! T-FIX-2005380：Del 删除当前轨、F2 打开重命名、文本输入内 Del 不删轨。
//!
//! 判据在**活窗口**上注入真 Slint 键事件（不是直接调模型函数）：新建轨回执承诺
//! 「Del 删除当前轨」，所以键路径必须与 `track-delete` 按钮落到同一个模型操作；
//! 重命名输入框内的 Delete 是文本编辑，⛔ 不能穿透成删轨。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
mod live;

use live::{LiveControlPlane, build_live_ui_with};
use serde_json::json;
use slint::Model as _;
use std::rc::Rc;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_mcp::live::request_line;
use yeban_ui_mcp::methods::{METHOD_DISPATCH_KEY_PRESS, METHOD_NODE};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_760_000_000_000;

fn press(plane: &mut LiveControlPlane, seq: i64, key_code: &str) {
    let pressed = plane.plane().try_line(&request_line(
        seq,
        METHOD_DISPATCH_KEY_PRESS,
        Some(json!({ "keyCode": key_code })),
    ));
    assert!(
        !pressed.is_error(),
        "键盘注入 {key_code} 必须落到真实窗口: {pressed:?}"
    );
}

fn tree_has(plane: &mut LiveControlPlane, seq: i64, id: &str) -> bool {
    !plane
        .plane()
        .try_line(&request_line(
            seq,
            METHOD_NODE,
            Some(json!({ "elementId": id })),
        ))
        .is_error()
}

fn focus_first_track_header(window: &yeban_app::ui::MainWindow, plane: &mut LiveControlPlane) {
    for round in 0..12 {
        if window.get_arrangement_focused_track_header() >= 0 {
            return;
        }
        press(plane, 100 + round, "Tab");
    }
    panic!("Tab 焦点链必须进入轨道头");
}

fn assemble() -> (yeban_app::ui::MainWindow, LiveControlPlane) {
    let project = filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<track-keyboard-2005380>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开会话"),
    ));
    let ui = build_live_ui_with(
        &project,
        &live::LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..live::LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    let view = yeban_app::bridge::ViewState::from_project(&project).expect("投影");
    yeban_app::host::wire_aether_actions(
        ui.ui(),
        Rc::clone(&port),
        Rc::new(std::cell::RefCell::new(
            yeban_app::engine_host::EngineHost::new(),
        )),
        Rc::new(std::cell::RefCell::new(view)),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    let plane = ui.into_control_plane(Permission::Interactive);
    (window, plane)
}

#[test]
fn delete_key_removes_the_current_track_and_reports_visibly() {
    let (window, mut plane) = assemble();
    window.set_arrangement_view(true);
    focus_first_track_header(&window, &mut plane);
    let before = window.get_tracks().row_count();
    assert!(before > 1, "样本工程必须有可删的展示轨");
    let name = window
        .get_tracks()
        .row_data(0)
        .expect("第 0 轨")
        .name
        .to_string();

    press(&mut plane, 1, "Delete");
    assert_eq!(
        window.get_tracks().row_count(),
        before - 1,
        "Del 必须真的删掉当前轨（不是只改提示）"
    );
    assert!(
        window.get_toast_message().contains("已删除轨道"),
        "Del 删轨必须有可见回执，实际：{}",
        window.get_toast_message()
    );
    assert!(
        window.get_toast_message().contains(&name),
        "回执必须点名删掉的轨道，实际：{}",
        window.get_toast_message()
    );
}

#[test]
fn f2_opens_the_inline_rename_editor_and_enter_commits() {
    let (window, mut plane) = assemble();
    window.set_arrangement_view(true);
    focus_first_track_header(&window, &mut plane);

    press(&mut plane, 2, "F2");
    assert!(
        tree_has(&mut plane, 3, "arrangement-track-rename-input"),
        "F2 必须打开既有内联重命名输入框"
    );
    for (offset, ch) in "Bass".chars().enumerate() {
        press(&mut plane, 4 + offset as i64, &ch.to_string());
    }
    press(&mut plane, 10, "Enter");
    assert!(
        !tree_has(&mut plane, 11, "arrangement-track-rename-input"),
        "Enter 后重命名输入框必须关闭"
    );
    assert_eq!(
        window
            .get_tracks()
            .row_data(0)
            .expect("第 0 轨")
            .name
            .to_string(),
        "Bass",
        "Enter 必须提交到权威工程"
    );
}

#[test]
fn delete_typed_inside_rename_editor_does_not_remove_the_track() {
    let (window, mut plane) = assemble();
    window.set_arrangement_view(true);
    focus_first_track_header(&window, &mut plane);
    let before = window.get_tracks().row_count();

    press(&mut plane, 12, "F2");
    assert!(
        tree_has(&mut plane, 13, "arrangement-track-rename-input"),
        "F2 必须先打开重命名输入框"
    );
    press(&mut plane, 14, "Delete");
    assert_eq!(
        window.get_tracks().row_count(),
        before,
        "文本输入焦点内的 Del 是编辑文本，⛔ 不得删轨"
    );
    assert!(
        tree_has(&mut plane, 15, "arrangement-track-rename-input"),
        "Del 不得把重命名输入框一起关掉"
    );
    press(&mut plane, 16, "Esc");
}
