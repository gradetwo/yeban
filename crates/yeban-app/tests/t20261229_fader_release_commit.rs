//! T-FIX-2020286: releasing a fader after coalesced/dropped move events must
//! still commit the final pointer position (no permanently lost channel trim).

use slint::Model as _;
use slint::platform::PointerEventButton;
use std::rc::Rc;
use std::str::FromStr as _;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ids::EntityId;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort};

fn setup() -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project projection");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    let session =
        UndoSession::open("t20261229-fader-release", "ui-test", project, 1).expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_mixer_edit(port.ui(), &undo);
    port.window().request_redraw();
    (port, undo)
}

#[test]
fn fader_release_without_move_events_commits_final_pointer_position() {
    let (mut port, undo) = setup();
    port.ui().invoke_apply_dock_tab("mixer".into());
    port.window().request_redraw();
    let tree = port.refresh_tree(None).expect("control tree");
    let node = tree
        .iter()
        .find(|node| node.id == "track-0-dock-fader")
        .unwrap_or_else(|| {
            let ids: Vec<&str> = tree
                .iter()
                .map(|node| node.id.as_str())
                .filter(|id| id.contains("fader") || id.contains("mixer") || id.contains("track-0"))
                .take(40)
                .collect();
            panic!("track-0-dock-fader missing; candidates={ids:?}");
        });
    let bounds = node.bounds.expect("track-0-dock-fader bounds");
    let ui = port.ui();
    let track_id = ui
        .get_track_ids()
        .row_data(0)
        .expect("track 0 id")
        .to_string();
    let track_id = EntityId::from_str(&track_id).expect("track id");
    let before = undo
        .project()
        .tracks
        .get(&track_id)
        .expect("track")
        .volume_db;
    let x = bounds.x as f64 + f64::from(bounds.width) / 2.0;
    let y = bounds.y as f64 + f64::from(bounds.height) / 2.0;

    // Simulate a drag whose move events were all coalesced away: down then up
    // 24px lower with zero move events in between.
    port.dispatch_pointer_down(
        "track-0-dock-fader",
        f64::from(bounds.width) / 2.0,
        f64::from(bounds.height) / 2.0,
        PointerButton::Left,
    )
    .expect("pointer down on fader");
    port.window().pointer_up(
        slint::LogicalPosition::new(x as f32, (y + 24.0) as f32),
        PointerEventButton::Left,
    );
    port.window().request_redraw();
    let after = undo
        .project()
        .tracks
        .get(&track_id)
        .expect("track")
        .volume_db;
    assert!(
        (after - before).abs() > 1.0,
        "release must commit final pointer y even with zero move events: before={before} after={after}"
    );
}
