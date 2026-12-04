//! T-FIX-840 活窗口判据：punch-in/out 打点可见入口、真实写入走带配置、非法区间响亮拒绝。
//! ⚠ 本文件不靠源码字符串判据：全部读活窗口属性与真 `UndoPort` 文档。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::{LivePort, write_artifact};
use yeban_ui_test_port::tree::ControlTree;
use yeban_ui_test_port::{PointerButton, Size, UiTestPort as _};

const NOW: u64 = 1_700_000_000_000;

fn live_window() -> (LivePort<yeban_app::ui::MainWindow>, Rc<UndoPort>) {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<punch>", "yeban-app", project.clone(), NOW).expect("打开"),
    ));
    let view_cell = Rc::new(RefCell::new(view.clone()));
    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    host::wire_aether_actions(
        live.ui(),
        Rc::clone(&undo),
        Rc::new(RefCell::new(yeban_app::engine_host::EngineHost::new())),
        view_cell,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    host::wire_undo(live.ui(), &undo);
    (live, undo)
}

fn click(live: &mut LivePort<yeban_app::ui::MainWindow>, id: &str) {
    live.dispatch_pointer_down(id, 12.0, 12.0, PointerButton::Left)
        .expect("press punch control");
    live.dispatch_pointer_up(PointerButton::Left)
        .expect("release punch control");
}

#[test]
fn punch_buttons_write_the_transport_config_and_reject_bad_ranges() {
    let (mut live, undo) = live_window();
    assert_eq!(live.ui().get_punch_in_ticks(), -1);
    assert_eq!(live.ui().get_punch_out_ticks(), -1);

    // ARCH-UI-005 / TEST-SPEC-004: exercise the actual controls and compare
    // the IN button's static pixels before and after selecting both markers.
    let before_json = live.refresh_tree(None).expect("unmarked tree").dump_json();
    let tree = ControlTree::from_json(&before_json).expect("unmarked JSON");
    let bounds = tree
        .find_by_id("transport-punch-in-button")
        .and_then(|node| node.bounds)
        .expect("visible Punch-in");
    assert!(tree.find_by_id("transport-punch-out-button").is_some());
    let before_frame = live.window().capture().expect("unmarked frame");

    live.ui().set_playhead_ticks(960);
    click(&mut live, "transport-punch-in-button");
    assert_eq!(live.ui().get_punch_in_ticks(), 960);
    assert_eq!(undo.project().transport.punch_in_tick, Some(960));

    live.ui().set_playhead_ticks(4_800);
    click(&mut live, "transport-punch-out-button");
    assert_eq!(live.ui().get_punch_out_ticks(), 4_800);
    assert_eq!(undo.project().transport.punch_out_tick, Some(4_800));

    let after_json = live.refresh_tree(None).expect("marked tree").dump_json();
    let tree = ControlTree::from_json(&after_json).expect("marked JSON");
    assert_eq!(
        tree.find_by_id("transport-punch-in-button")
            .and_then(|node| node.value.as_deref()),
        Some("960"),
    );
    assert_eq!(
        tree.find_by_id("transport-punch-out-button")
            .and_then(|node| node.value.as_deref()),
        Some("4800"),
    );
    assert!(tree.find_by_id("transport-punch-clear-button").is_some());
    let after_bounds = tree
        .find_by_id("transport-punch-in-button")
        .and_then(|node| node.bounds)
        .expect("visible marked Punch-in");
    let after_frame = live.window().capture().expect("marked frame");
    let x = u32::try_from(bounds.x + 4).expect("visible x");
    let y = u32::try_from(bounds.y + 4).expect("visible y");
    let after_x = u32::try_from(after_bounds.x + 4).expect("visible marked x");
    let after_y = u32::try_from(after_bounds.y + 4).expect("visible marked y");
    assert!(
        (0..8).any(|row| (0..16).any(|col| before_frame.pixel(x + col, y + row)
            != after_frame.pixel(after_x + col, after_y + row))),
        "the marked IN control must differ from its inactive frame"
    );
    let before_image =
        write_artifact("t2004758-unmarked", &before_frame).expect("unmarked evidence");
    let after_image = write_artifact("t2004758-marked", &after_frame).expect("marked evidence");
    std::fs::write(before_image.with_extension("json"), before_json)
        .expect("unmarked JSON evidence");
    std::fs::write(after_image.with_extension("json"), after_json).expect("marked JSON evidence");

    let before = undo.project().transport;
    live.ui().set_playhead_ticks(120);
    click(&mut live, "transport-punch-out-button");
    assert_eq!(
        undo.project().transport,
        before,
        "invalid range leaves the document unchanged"
    );
    assert_eq!(live.ui().get_punch_out_ticks(), 4_800);
    assert!(live.ui().get_toast_is_error());
    assert!(live.ui().get_status_selection().contains("必须晚于"));

    live.ui().invoke_clear_punch();
    assert_eq!(undo.project().transport.punch_in_tick, None);
    assert_eq!(undo.project().transport.punch_out_tick, None);
    assert_eq!(live.ui().get_punch_out_ticks(), -1);
    live.ui().invoke_undo_step();
    assert_eq!(undo.project().transport, before);
    assert_eq!(live.ui().get_punch_in_ticks(), 960);
    assert_eq!(live.ui().get_punch_out_ticks(), 4_800);
}
