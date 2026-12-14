//! T-FIX-2016005 回归：卷帘 Ctrl+A / Delete / Ctrl+Z 三步之后，
//! 选区状态栏（`status-selection`）与音符高亮（`note-selected`）
//! 必须与真实选区一致。
//!
//! - Ctrl+A 后：选中颗数 = 当前绘制音符数，状态栏「选区 N·…」的 N 与之相符，
//!   每颗已绘制音符的高亮标志均为 true；
//! - Delete 后：只删实际选区，状态栏回到「选区 无」，选中颗数 0；
//! - Ctrl+Z 后：音符全部恢复，选区仍为空（删除时已清空），状态栏仍为「选区 无」。

use slint::Model as _;
use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

/// 状态栏空选区文本（中文界面；与 `host::STATUS_SELECTION_EMPTY` 同值）。
const EMPTY_SELECTION: &str = "选区 无";

fn all_flags_true(ui: &yeban_app::ui::MainWindow) -> bool {
    let model = ui.get_note_selected();
    let drawn = ui.get_note_ulids().row_count();
    if model.row_count() != drawn {
        return false;
    }
    (0..drawn).all(|i| model.row_data(i).unwrap_or(false))
}

#[test]
fn select_all_delete_undo_refreshes_status_bar() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    port.ui().set_show_lower_dock(true);
    port.ui().set_lower_dock_height(520.0);
    port.ui().invoke_apply_dock_tab("pianoroll".into());
    let _production = Rc::new(RefCell::new(
        ProductionLoop::start(&project, 0).expect("生产环启动"),
    ));
    let session = UndoSession::open("roll-select-all-status", "ui-test", project.clone(), 1)
        .expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_roll_edit(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热卷帘绘制");
    let ui = port.ui();
    ui.invoke_focus_shortcut_layer();
    ui.invoke_focus_shortcut_layer();

    let drawn = ui.get_note_ulids().row_count();
    assert!(drawn >= 2, "夹具卷帘至少应绘制两颗音符，实测 {drawn}");
    println!(
        "initial: drawn={drawn} status={:?}",
        ui.get_status_selection().to_string()
    );

    // 第 1 步：Ctrl+A 全选当前卷帘作用域里的音符。
    assert!(
        ui.invoke_key_action(
            "a".into(),
            false,
            !cfg!(target_os = "macos"),
            false,
            cfg!(target_os = "macos")
        ),
        "Ctrl+A 应被快捷键派发接受"
    );
    port.window().request_redraw();
    let selected = ui.get_selected_note_count();
    let status = ui.get_status_selection().to_string();
    println!("after Ctrl+A: drawn={drawn} selected={selected} status={status:?}");
    assert_eq!(selected as usize, drawn, "Ctrl+A 应选中全部已绘制音符");
    assert!(
        status.starts_with(&format!("选区 {drawn}·")),
        "状态栏颗数应与真实选区一致，实测 {status:?}"
    );
    assert!(
        all_flags_true(ui),
        "全部已绘制音符都应高亮（note-selected 全 true）"
    );

    // 第 2 步：Delete 只删实际选区。
    assert!(
        ui.invoke_key_action("\u{7f}".into(), false, false, false, false),
        "Delete 应被快捷键派发接受"
    );
    port.window().request_redraw();
    let after_delete = ui.get_note_ulids().row_count();
    let status = ui.get_status_selection().to_string();
    println!("after Delete: notes={after_delete} status={status:?}");
    assert_eq!(
        after_delete, 0,
        "Delete 应删掉全部已选音符（Ctrl+A 已全选）"
    );
    assert_eq!(ui.get_selected_note_count(), 0, "删除后选中颗数应为 0");
    assert_eq!(
        status, EMPTY_SELECTION,
        "删除后状态栏应回到空选区，实测 {status:?}"
    );

    // 第 3 步：Ctrl+Z 恢复音符；选区仍为空，状态栏与真实状态一致。
    assert!(
        ui.invoke_key_action(
            "z".into(),
            false,
            !cfg!(target_os = "macos"),
            false,
            cfg!(target_os = "macos")
        ),
        "Ctrl+Z 应被快捷键派发接受"
    );
    port.window().request_redraw();
    let after_undo = ui.get_note_ulids().row_count();
    let status = ui.get_status_selection().to_string();
    println!("after Ctrl+Z: notes={after_undo} status={status:?}");
    assert_eq!(after_undo, drawn, "Ctrl+Z 应恢复全部被删音符");
    assert_eq!(
        ui.get_selected_note_count(),
        0,
        "撤销后选区仍为空（删除时已清空）"
    );
    assert_eq!(
        status, EMPTY_SELECTION,
        "撤销后状态栏应与真实状态一致（空选区），实测 {status:?}"
    );
}
