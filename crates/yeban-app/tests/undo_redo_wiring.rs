//! T-FIX-2005434 / T-FIX-2005614：Ctrl+Y、菜单置灰、画布取焦三条路径的源码判据。
//!
//! Ctrl+Y 的行为判据 `command_y_is_redo_and_does_not_disturb_its_neighbours`
//! 住在 `src/input.rs` 的 `#[cfg(test)]` 模块，由 `yeban-app --lib` 执行；
//! 本文件钉住 UI 接线。活窗口焦点行为由 CI 的 Tier-1 判据覆盖。
//!
//! 本节点按任务要求执行了本文件；AGENTS.md §5 的重型 app 测试仍以 CI 为准。

#[test]
fn ctrl_y_is_mapped_to_redo() {
    let input = include_str!("../src/input.rs");
    assert!(input.contains("KeyY,"), "物理键表必须有 Y");
    assert!(
        input.contains("(Key::Character('y'), false, false) => Resolution::Action(Action::Redo)"),
        "Ctrl/Cmd+Y 必须映射到 Redo"
    );
    assert!(
        input.contains("fn command_y_is_redo_and_does_not_disturb_its_neighbours()"),
        "必须有 Ctrl+Y 行为判据"
    );
}

#[test]
fn undo_redo_menu_items_follow_history_state() {
    let app = include_str!("../ui/app.slint");
    assert!(
        app.contains(
            "MenuItem { title: @tr(\"撤销上一步 (Cmd/Ctrl+Z)\"); enabled: root.undo-can-undo;"
        ),
        "撤销菜单项必须随 undo-can-undo 置灰"
    );
    assert!(
        app.contains(
            "MenuItem { title: @tr(\"重做 (Cmd/Ctrl+Shift+Z)\"); enabled: root.undo-can-redo;"
        ),
        "重做菜单项必须随 undo-can-redo 置灰"
    );
}

#[test]
fn blank_canvas_click_restores_keyboard_focus() {
    let arrangement = include_str!("../ui/arrangement.slint");
    assert!(
        arrangement.contains("callback request-focus-shortcut-layer();"),
        "编曲画布必须有取焦回调"
    );
    assert!(
        arrangement.contains("root.request-focus-shortcut-layer();"),
        "空白画布按下必须请求取焦"
    );
    let app = include_str!("../ui/app.slint");
    assert!(
        app.contains("request-focus-shortcut-layer() => { root.focus-shortcut-layer(); }"),
        "取焦回调必须转到 key-handler"
    );
}
