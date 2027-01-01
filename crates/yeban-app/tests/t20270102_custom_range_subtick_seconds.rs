//! T-FIX-2021351 (ISS-MYCGFNKX-FD0013): GUI custom export start/end in
//! seconds were floored to whole ticks, so 0.001..0.061s (2880 frames
//! requested at 48kHz) exported frames [25, 2925) = 2900 frames while
//! the readout and result still labelled it 60ms. Seconds endpoints
//! must resolve at the requested frame boundaries; explicit tick
//! endpoints (1t..49t) keep their existing mapping.
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270102_custom_range_subtick_seconds`

use std::rc::Rc;

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::cli::Language;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::demo_project_assets;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

struct Harness {
    port: LivePort<MainWindow>,
    undo: Rc<UndoPort>,
    _midi: host::MidiInState,
}

fn boot(project: &yeban_model::YebanProjectV1) -> Harness {
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open(
        "t20270102_custom_range_subtick_seconds",
        "ui-test",
        project.clone(),
        1,
    )
    .expect("undo");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    let midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(NoPicker),
    );
    Harness {
        port,
        undo,
        _midi: midi,
    }
}

#[test]
fn custom_seconds_range_resolves_at_requested_frames() {
    let project = demo_project();
    let harness = boot(&project);
    let ui = harness.port.ui();
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();
    ui.invoke_select_export_range("custom".into());
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "custom");

    // Sub-tick seconds: 0.001..0.061s is frames [48, 2928) = 2880
    // frames = 0.060s exactly, not the tick-floored [25, 2925).
    ui.set_export_wav_custom_start("0.001".into());
    ui.set_export_wav_custom_end("0.061".into());
    ui.invoke_export_wav_custom_range_edited();
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("0.001–0.061") && readout.contains("0.060 秒"),
        "sub-tick seconds readout must name the requested boundaries: {readout}"
    );
    assert!(
        !readout.contains("0.0609375"),
        "readout must not show the tick-floored end: {readout}"
    );
    assert_eq!(
        ui.get_export_wav_seconds().as_str(),
        "0.060",
        "auto duration field agrees with the 2880-frame range"
    );

    // Whole-second range stays exact.
    ui.set_export_wav_custom_start("0s".into());
    ui.set_export_wav_custom_end("1s".into());
    ui.invoke_export_wav_custom_range_edited();
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("0.000–1.000") && readout.contains("1.000 秒"),
        "whole-second readout: {readout}"
    );
    assert_eq!(ui.get_export_wav_seconds().as_str(), "1.000");

    // Explicit tick input keeps its existing mapping: 1t..49t at this
    // tempo and rate is frames [25, 1225) = 1200 frames = 0.025s, and
    // the readout names the sub-millisecond boundaries honestly.
    ui.set_export_wav_custom_start("1t".into());
    ui.set_export_wav_custom_end("49t".into());
    ui.invoke_export_wav_custom_range_edited();
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("0.000521–0.025521") && readout.contains("0.025 秒"),
        "explicit tick readout: {readout}"
    );
    assert_eq!(ui.get_export_wav_seconds().as_str(), "0.025");
    let _ = harness.undo;
}
