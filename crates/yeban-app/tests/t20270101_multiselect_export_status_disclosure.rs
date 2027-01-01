//! T-FIX-2020755 (ISS-MYAHGI5Z-C51B5D): multi-selecting clips must be
//! disclosed truthfully in both places that report the selection:
//! the export dialog's "selected clips" range readout (the range is the
//! union span, including unselected content between clips) and the
//! status-bar selection cell (which previously only reported note
//! selection and showed "选区 无" for a clip multi-selection).
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270101_multiselect_export_status_disclosure`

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
        "t20270101_multiselect_export_status_disclosure",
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
fn multiselect_disclosed_in_export_readout_and_status_bar() {
    let project = demo_project();
    let mut placements: Vec<(u64, String)> = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .map(|placement| (placement.start_tick, placement.id.to_canonical_string()))
        .collect();
    placements.sort();
    placements.dedup();
    assert!(
        placements.len() >= 2,
        "demo project needs at least two placements"
    );
    let first = placements[0].1.clone();
    let second = placements[placements.len() - 1].1.clone();
    assert_ne!(first, second);

    let harness = boot(&project);
    let ui = harness.port.ui();

    // Multi-select two clips through the single clip-selection writer.
    let selected = vec![first.clone(), second.clone()];
    host::apply_clip_selection_with_region(ui, &selected, &second, Some(&project));
    let status = ui.get_status_selection();
    assert!(
        status.contains("2 个片段"),
        "status bar must disclose the clip multi-selection count: {status}"
    );
    assert!(
        !status.contains("选区 无"),
        "status bar must not claim no selection: {status}"
    );

    // Export dialog: choosing the selection range discloses the count and
    // the union-span semantics in the readout.
    ui.set_export_wav_open(true);
    ui.invoke_open_export_wav();
    ui.invoke_select_export_range("selection".into());
    assert_eq!(ui.get_export_wav_range_mode().as_str(), "selection");
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("多选 2 个片段") && readout.contains("并集跨度"),
        "export readout must disclose multi-selection union span: {readout}"
    );

    // Single selection: no multi-selection claim, status still truthful.
    let single = vec![first.clone()];
    host::apply_clip_selection_with_region(ui, &single, &first, Some(&project));
    let status = ui.get_status_selection();
    assert!(
        status.contains("1 个片段"),
        "status bar must disclose the single clip selection: {status}"
    );
    ui.invoke_select_export_range("selection".into());
    let readout = ui.get_export_wav_range_readout();
    assert!(
        readout.contains("选中片段") && !readout.contains("多选"),
        "single-selection readout must not claim multi-selection: {readout}"
    );
    let _ = harness.undo;
}
