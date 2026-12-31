//! T-FIX-2020874 (ISS-MYAYPA37-0E9D58): with no loop span and no clip
//! selection, choosing the cycle or selection export range must loud-reject
//! and keep the previous range instead of silently exporting the whole
//! song. The production fix landed in T-FIX-2020649 (9edf4ba23); this is
//! the behavioral regression for it (the earlier guard only asserted
//! source strings). With a loop span or a selection present, the same
//! choices must succeed.
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270101_export_range_loud_reject`

use std::rc::Rc;

use slint::{ModelRc, SharedString, VecModel};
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
        "t20270101_export_range_loud_reject",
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
fn cycle_and_selection_ranges_loud_reject_without_loop_or_selection() {
    let project = demo_project();
    let clip_id = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .next()
        .expect("demo project has a placed clip")
        .id
        .to_canonical_string();
    let mut harness = boot(&project);
    let ui = harness.port.ui();
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();

    // No loop span, no selection: both choices must reject loudly and keep
    // the original full-song range, never silently accept-then-export-full.
    ui.set_cycle_start_ticks(0);
    ui.set_cycle_end_ticks(0);
    ui.set_selected_clip_ulid("".into());
    ui.set_selected_clip_ulids(ModelRc::new(VecModel::<SharedString>::from(Vec::new())));
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "full");

    ui.invoke_select_export_range("cycle".into());
    assert_eq!(
        ui.get_export_wav_range_mode().as_str(),
        "full",
        "rejected cycle choice must keep the original range"
    );
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("循环") && readout.contains("没有有效的循环区间"),
        "cycle rejection must be disclosed in the readout: {readout}"
    );
    assert!(ui.get_show_floating_toast(), "cycle rejection must toast");
    assert!(
        ui.get_toast_message().contains("没有有效的循环区间"),
        "toast must name the missing loop: {}",
        ui.get_toast_message()
    );

    ui.invoke_select_export_range("selection".into());
    assert_eq!(
        ui.get_export_wav_range_mode().as_str(),
        "full",
        "rejected selection choice must keep the original range"
    );
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("选中片段") && readout.contains("没有选中片段"),
        "selection rejection must be disclosed in the readout: {readout}"
    );
    assert!(
        ui.get_toast_message().contains("没有选中片段"),
        "toast must name the missing selection: {}",
        ui.get_toast_message()
    );

    // With a loop span present the cycle choice succeeds (1920 ticks = 1s
    // at the demo tempo), and with a clip selected so does selection.
    ui.set_cycle_start_ticks(0);
    ui.set_cycle_end_ticks(1920);
    ui.invoke_select_export_range("cycle".into());
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "cycle");
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("循环") && readout.contains("1.000"),
        "cycle readout: {readout}"
    );

    ui.set_selected_clip_ulids(ModelRc::new(VecModel::<SharedString>::from(vec![
        SharedString::from(clip_id.as_str()),
    ])));
    ui.invoke_select_export_range("selection".into());
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "selection");
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("选中片段") && !readout.contains("没有选中片段"),
        "selection readout: {readout}"
    );
    let _ = harness.undo;
}
