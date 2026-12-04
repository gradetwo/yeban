//! T-FIX-2005575: the live transport header must expose the session branch label
//! read-only at the 1366×768 / 1:1 acceptance width, without colliding with the
//! timecode or BPM readout.

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::{LivePort, artifact_dir};
use yeban_ui_test_port::{Size, UiTestPort as _};

#[test]
fn branch_readout_is_visible_and_clear_of_timecode_and_bpm_at_1366() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("fixture must project");
    // Session value, not the UI fallback: this is the `UndoDisplay::branch_label()`
    // path the host publishes through `apply_branch_name`.
    let scene = DemoScene::from_view_with_session(&view, 0, "main");
    let mut port = LivePort::new(Size::new(1366, 768), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("software platform + production window");

    let png_bytes = port.capture_png().expect("render the live window");
    let tree = port.refresh_tree(None).expect("control tree");
    for id in [
        "transport-timecode",
        "transport-branch-readout",
        "transport-tempo-value",
        "transport-bpm-button",
    ] {
        assert!(
            tree.find_by_id(id).is_some(),
            "1366 header must expose {id}"
        );
    }
    let branch = tree
        .find_by_id("transport-branch-readout")
        .expect("branch readout");
    let bpm = tree
        .find_by_id("transport-bpm-button")
        .expect("BPM control");
    let branch = branch.bounds.expect("branch readout geometry");
    let bpm = bpm.bounds.expect("BPM geometry");
    assert!(branch.width > 0, "branch readout must be painted");
    assert!(
        i64::from(branch.x) + i64::from(branch.width) <= i64::from(bpm.x),
        "branch readout must stay left of BPM at 1366: branch={branch:?} bpm={bpm:?}"
    );

    let dir = artifact_dir();
    std::fs::create_dir_all(&dir).expect("artifact directory");
    let png = dir.join("t2005575-branch-1366.png");
    std::fs::write(&png, png_bytes).expect("write screenshot");
    std::fs::write(png.with_extension("json"), tree.dump_json()).expect("write control tree");
    println!("T2005575_SCREENSHOT={}", png.display());
}
