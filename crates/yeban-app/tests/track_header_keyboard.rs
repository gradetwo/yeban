//! T-FIX-1481：轨道头键盘焦点 + F2 / Shift+F10 键盘路径。
//!
//! 判据在**活窗口**上注入真 Slint 键事件（不是直接调 Rust 回调）：
//! 1. Tab 进入轨道头（`arrangement-focused-track-header` 从 -1 变 0）；
//! 2. F2 打开既有 `arrangement-track-rename-input`，输入 + Enter 后权威轨道名实际变化；
//! 3. 再次 F2 + 输入 + Esc：轨道名不变（取消）；
//! 4. Shift+F10 打开既有轨道右键菜单（`arrangement-track-context-rename` 进入树）。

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

fn assemble() -> (yeban_app::ui::MainWindow, LiveControlPlane) {
    let project = filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<track-header-keyboard>",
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

#[test]
fn tab_reaches_track_header_and_f2_renames_with_escape_cancel() {
    let (window, mut plane) = assemble();
    window.set_arrangement_view(true);

    let mut reached = false;
    for round in 0..12 {
        press(&mut plane, 1 + round, "Tab");
        let focused = window.get_arrangement_focused_track_header();
        if focused >= 0 {
            reached = true;
            break;
        }
    }
    assert!(reached, "Tab 焦点链必须进入轨道头（12 次内）");
    assert_eq!(
        window.get_arrangement_focused_track_header(),
        0,
        "首个进入的轨道头应为第 0 轨"
    );

    press(&mut plane, 20, "F2");
    assert!(
        tree_has(&mut plane, 21, "arrangement-track-rename-input"),
        "F2 后必须出现 arrangement-track-rename-input"
    );

    for (offset, ch) in "Bass".chars().enumerate() {
        press(&mut plane, 22 + offset as i64, &ch.to_string());
    }
    press(&mut plane, 30, "Enter");
    let renamed = window
        .get_tracks()
        .row_data(0)
        .expect("第 0 轨")
        .name
        .to_string();
    assert_eq!(renamed, "Bass", "Enter 后第 0 轨的权威名字必须更新");

    // 提交后输入框销毁，焦点暂时离开轨道头；纯键盘用户再按 Tab 回到轨道头。
    for round in 0..12 {
        if window.get_arrangement_focused_track_header() >= 0 {
            break;
        }
        press(&mut plane, 60 + round, "Tab");
    }
    assert_eq!(
        window.get_arrangement_focused_track_header(),
        0,
        "提交后 Tab 必须能重新把焦点落在第 0 轨包头"
    );

    press(&mut plane, 31, "F2");
    assert!(
        tree_has(&mut plane, 32, "arrangement-track-rename-input"),
        "第二次 F2 必须重新进入编辑态"
    );
    for (offset, ch) in "Nope".chars().enumerate() {
        press(&mut plane, 33 + offset as i64, &ch.to_string());
    }
    press(&mut plane, 40, "Esc");
    assert!(
        !tree_has(&mut plane, 41, "arrangement-track-rename-input"),
        "Esc 必须关闭重命名输入框"
    );
    let after_escape = window
        .get_tracks()
        .row_data(0)
        .expect("第 0 轨")
        .name
        .to_string();
    assert_eq!(after_escape, "Bass", "Esc 不得提交草稿");

    for round in 0..12 {
        if window.get_arrangement_focused_track_header() >= 0 {
            break;
        }
        press(&mut plane, 70 + round, "Tab");
    }
    assert_eq!(
        window.get_arrangement_focused_track_header(),
        0,
        "Esc 后 Tab 必须能重新把焦点落在第 0 轨包头"
    );

    press(&mut plane, 50, "Shift+F10");
    assert!(
        tree_has(&mut plane, 51, "arrangement-track-context-rename"),
        "Shift+F10 必须打开轨道右键菜单（重命名条目在树里）"
    );
}
