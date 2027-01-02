// @ui-declaration-guard: T-FIX-2020908 — interactive LivePort fader double-click test paired with a Slint tooltip template declaration check.
//! T-FIX-2020908 regression: double-clicking the compact track-header fader
//! resets volume to 0 dB through the same commit path as dragging, including
//! tracks whose volume automation lane is active, and updates the visible
//! readout/tooltip with exact undo/redo restoration.

use std::rc::Rc;
use std::str::FromStr as _;

use slint::LogicalPosition;
use slint::Model as _;
use slint::platform::PointerEventButton;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ids::EntityId;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn setup() -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project projection");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    let session =
        UndoSession::open("t20270102-fader-dblclick", "ui-test", project, 1).expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_mixer_edit(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    port.window().request_redraw();
    (port, undo)
}

fn double_click(port: &LivePort<MainWindow>, x: f32, y: f32) {
    let pos = LogicalPosition::new(x, y);
    port.window().pointer_down(pos, PointerEventButton::Left);
    port.window().pointer_up(pos, PointerEventButton::Left);
    port.window().pointer_down(pos, PointerEventButton::Left);
    port.window().pointer_up(pos, PointerEventButton::Left);
}

fn effective_volume(undo: &UndoPort, track_id: EntityId, tick: u64) -> f32 {
    undo.project()
        .automation_value_at(
            &yeban_model::AutomationTarget::TrackVolume { track_id },
            tick,
        )
        .ok()
        .flatten()
        .unwrap_or_else(|| {
            undo.project()
                .tracks
                .get(&track_id)
                .expect("track")
                .volume_db
        })
}

#[test]
fn track_header_volume_double_click_resets_to_zero_with_active_automation() {
    let (mut port, undo) = setup();
    let tree = port.refresh_tree(None).expect("control tree");
    let header = tree
        .iter()
        .find(|node| node.id == "track-0-header")
        .expect("track-0-header");
    let bounds = header.bounds.expect("header bounds");
    let right = bounds.x as f32 + bounds.width as f32;
    let bottom = bounds.y as f32 + bounds.height as f32;
    let track_id = port
        .ui()
        .get_track_ids()
        .row_data(0)
        .expect("track id")
        .to_string();
    let track_id = EntityId::from_str(&track_id).expect("track id parse");

    let has_active_volume_lane = undo
        .project()
        .tracks
        .get(&track_id)
        .expect("track")
        .automation_lanes
        .values()
        .any(|lane| {
            lane.read_enabled
                && !lane.points.is_empty()
                && matches!(
                    lane.target,
                    yeban_model::AutomationTarget::TrackVolume { .. }
                )
        });
    assert!(
        has_active_volume_lane,
        "fixture must have an active TrackVolume automation lane"
    );

    // Volume hit area sits at the right end of the header row: meter 6px,
    // gap 4px, volume 44px, right padding 10px; use its center.
    let vol_x = right - 42.0;
    let row_y = bottom - 16.0;
    port.window()
        .pointer_down(LogicalPosition::new(vol_x, row_y), PointerEventButton::Left);
    port.window()
        .pointer_move(LogicalPosition::new(vol_x, row_y - 20.0));
    port.window().pointer_up(
        LogicalPosition::new(vol_x, row_y - 20.0),
        PointerEventButton::Left,
    );
    let dragged_db = undo
        .project()
        .tracks
        .get(&track_id)
        .expect("track")
        .volume_db;
    assert!(
        dragged_db.abs() > 1.0,
        "drag must change track volume, got {dragged_db}"
    );
    let dragged_display = format!("{dragged_db:.1}");
    assert_eq!(
        port.ui().get_track_volumes().row_data(0).as_deref(),
        Some(dragged_display.as_str()),
        "drag preview must be visible before reset"
    );

    std::thread::sleep(std::time::Duration::from_millis(600));
    double_click(&port, vol_x, row_y);

    let after_reset = undo
        .project()
        .tracks
        .get(&track_id)
        .expect("track")
        .volume_db;
    assert!(
        after_reset.to_bits() == 0.0_f32.to_bits(),
        "double-click must reset track volume to 0 dB, got {after_reset}"
    );
    assert_eq!(
        port.ui().get_track_volumes().row_data(0).as_deref(),
        Some("0.0"),
        "visible header readout/tooltip source must show 0.0 dB after reset"
    );
    assert_eq!(
        port.ui()
            .get_tracks()
            .row_data(0)
            .expect("row")
            .volume_db
            .to_bits(),
        0.0_f32.to_bits(),
        "track model row volume must match reset value"
    );
    let effective_after_reset = effective_volume(&undo, track_id, 0);
    assert!(
        effective_after_reset.abs() < 1e-4,
        "effective automated volume at cursor must be 0 dB after reset, got {effective_after_reset}"
    );

    port.ui().invoke_undo_step();
    let undo_db = undo
        .project()
        .tracks
        .get(&track_id)
        .expect("track")
        .volume_db;
    assert!(
        (undo_db - dragged_db).abs() < 1e-4,
        "undo must restore dragged volume {dragged_db}, got {undo_db}"
    );
    let undo_display = format!("{undo_db:.1}");
    assert_eq!(
        port.ui().get_track_volumes().row_data(0).as_deref(),
        Some(undo_display.as_str()),
        "undo must restore visible readout matching restored volume"
    );
    let effective_after_undo = effective_volume(&undo, track_id, 0);
    assert!(
        (effective_after_undo - dragged_db).abs() < 1e-3,
        "undo must restore effective automated volume at cursor, got {effective_after_undo}"
    );

    port.ui().invoke_redo_step();
    let redo_db = undo
        .project()
        .tracks
        .get(&track_id)
        .expect("track")
        .volume_db;
    assert!(
        redo_db.to_bits() == 0.0_f32.to_bits(),
        "redo must reapply 0 dB reset, got {redo_db}"
    );
    assert_eq!(
        port.ui().get_track_volumes().row_data(0).as_deref(),
        Some("0.0"),
        "redo must restore visible readout to 0.0 dB"
    );
    let effective_after_redo = effective_volume(&undo, track_id, 0);
    assert!(
        effective_after_redo.abs() < 1e-4,
        "redo must restore effective automated volume to 0 dB, got {effective_after_redo}"
    );

    // Pan double-click path remains aligned: resets to center and updates readout.
    double_click(&port, right - 87.0, row_y);
    let pan = undo.project().tracks.get(&track_id).expect("track").pan;
    assert!(
        pan.to_bits() == 0.0_f32.to_bits(),
        "pan double-click must reset to center, got {pan}"
    );
    assert_eq!(
        port.ui().get_track_pans().row_data(0).as_deref(),
        Some("C"),
        "pan readout must show center after reset"
    );
}

#[test]
fn tooltip_template_uses_live_volume_readout_in_zh_cn_and_en_us() {
    let msgid = "推子： {} dB (上下拖拽调节，双击归 0 dB)";
    let arrangement =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/ui/arrangement.slint"))
            .expect("arrangement.slint");
    assert!(
        arrangement.contains(&format!(
            "text: @tr(\"{msgid}\", root.track-volumes.length > idx ? root.track-volumes[idx]"
        )),
        "header fader tooltip must render the live track-volumes readout, not stale track data"
    );
    use yeban_app::cli::Language;
    // Pin both accepted locales explicitly instead of depending on process locale.
    assert_eq!(yeban_app::i18n::tr_in(Language::ZhCn, msgid), msgid);
    let en = yeban_app::i18n::tr_in(Language::EnUs, msgid);
    assert!(
        en.contains("{}") && en.contains("Double-Click for 0 dB"),
        "en_US tooltip must keep placeholder and 0 dB double-click promise, got {en}"
    );
}
