//! T-FIX-2020659: marker list row click / prev / next jumps must reveal an
//! offscreen target in the arrangement viewport and leave an in-viewport
//! target's scroll offset untouched.

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::{EntityId, PlaybackMarker};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

const VIEWPORT_PX: f32 = 1600.0;
const TPP: u64 = 30;

#[test]
fn marker_jump_scrolls_offscreen_target_and_keeps_onscreen_scroll() {
    let mut project = yeban_model::samples::filled_project();
    project.markers.clear();
    let near = PlaybackMarker {
        id: EntityId::new(),
        tick: 69_000, // 2300px @ 30 tpp
        label: "Near".to_owned(),
    };
    let far = PlaybackMarker {
        id: EntityId::new(),
        tick: 120_000, // 4000px @ 30 tpp
        label: "Far".to_owned(),
    };
    project.markers = vec![near.clone(), far.clone()];
    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("port");
    let session = UndoSession::open("t20659-marker-scroll", "ui-test", project.clone(), 1)
        .expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    host::wire_marker_actions(port.ui(), Rc::clone(&engine), Some(Rc::clone(&undo)));

    let ui = port.ui();
    ui.set_roll_ticks_per_pixel(TPP as i32);
    ui.set_arrangement_content_px(100_000.0);
    ui.set_roll_scroll_x(0.0);
    let far_px = far.tick as f32 / TPP as f32;
    ui.invoke_marker_jump_to(far.id.to_canonical_string().into());
    let scroll_after_far = ui.get_roll_scroll_x();
    assert!(
        scroll_after_far > 0.0,
        "offscreen marker jump must scroll viewport, got scroll={scroll_after_far}"
    );
    assert!(
        far_px >= scroll_after_far && far_px <= scroll_after_far + VIEWPORT_PX,
        "far target px={far_px} must be inside viewport [{scroll_after_far}, {}]",
        scroll_after_far + VIEWPORT_PX
    );

    let in_view_scroll = 2000.0_f32;
    ui.set_roll_scroll_x(in_view_scroll);
    let near_px = near.tick as f32 / TPP as f32;
    assert!(near_px >= in_view_scroll && near_px <= in_view_scroll + VIEWPORT_PX);
    ui.invoke_marker_jump_to(near.id.to_canonical_string().into());
    assert!(
        (ui.get_roll_scroll_x() - in_view_scroll).abs() < 0.01,
        "in-viewport marker jump must not move viewport: {} -> {}",
        in_view_scroll,
        ui.get_roll_scroll_x()
    );

    // Prev/next use the same shared reveal path: from far tick, prev must
    // reveal near tick (currently offscreen when scroll is left at far).
    ui.set_roll_scroll_x(0.0);
    ui.set_playhead_ticks(i32::try_from(far.tick).unwrap_or(i32::MAX));
    ui.invoke_marker_jump_prev();
    let scroll_after_prev = ui.get_roll_scroll_x();
    assert!(
        near_px >= scroll_after_prev && near_px <= scroll_after_prev + VIEWPORT_PX,
        "prev jump target px={near_px} must be inside viewport [{scroll_after_prev}, {}]",
        scroll_after_prev + VIEWPORT_PX
    );
}
