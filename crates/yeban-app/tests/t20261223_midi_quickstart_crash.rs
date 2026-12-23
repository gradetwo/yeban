//! 回归判据：File → New MIDI clip and open the piano roll（`midi-quickstart`）
//! 不得让进程退出；提交后必须打开下坞钢琴卷帘并选中新片段。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

#[test]
fn midi_quickstart_opens_piano_roll_and_selects_new_clip() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("工程投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("midi-quickstart", "ui-test", project.clone(), 1).expect("undo session"),
    ));
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(&project).expect("live 投影"),
    ));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    host::wire_roll_edit(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);

    port.ui().invoke_command_execute("midi-quickstart".into());
    port.window().request_redraw();
    let _ = port.window().capture().expect("钢琴卷帘首帧渲染");
    let _ = port.refresh_tree(None).expect("控件树");

    let ui = port.ui();
    assert!(ui.get_show_lower_dock(), "下坞必须打开");
    assert_eq!(ui.get_console_tab(), 0, "下坞必须切到钢琴卷帘页签");
    assert!(
        !ui.get_selected_clip_ulid().is_empty(),
        "必须选中新建的 MIDI 片段"
    );
    assert!(
        port.tree().iter().any(|node| node.id == "piano-roll-grid"),
        "钢琴卷帘网格必须在控件树中实例化"
    );
}
