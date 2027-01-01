//! T-FIX-2020755 (ISS-MYAHGI5Z-C51B5D): multi-selecting clips must be
//! disclosed truthfully in both places that report the selection:
//! the export dialog's "selected clips" range readout (the range is the
//! union span, including unselected content between clips) and the
//! status-bar selection cell (which previously only reported note
//! selection and showed "选区 无" for a clip multi-selection).
//!
//! Run with:
//! `cargo test -p yeban-app --features ui-test-port --test t20270101_multiselect_export_status_disclosure`

use std::cell::RefCell;
use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::cli::Language;
use yeban_app::engine_host::EngineHost;
use yeban_app::file_picker::NoPicker;
use yeban_app::host::{self, ModulePaths};
use yeban_app::input::InputContext;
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
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    let live_view = Rc::new(RefCell::new(
        ViewState::from_project(project).expect("live view"),
    ));
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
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

/// T-FIX-2020786 (ISS-MYAJT7VD-47D0C3): arrangement Ctrl+A multi-select must
/// disclose the selected clip count in both the status-bar selection cell and
/// the inspector fragment card, and toggling the inspector/sound-library or
/// other layout zones must never replace that user-visible cell with an
/// internal layout debug string.
#[test]
fn ctrl_a_multiselect_count_survives_zone_toggles() {
    let mut project = demo_project();
    let mut placement_ids: Vec<_> = project
        .tracks
        .values()
        .flat_map(|track| track.clips.keys().copied())
        .collect();
    placement_ids.sort();
    while placement_ids.len() > 2 {
        let extra = placement_ids.pop().expect("extra placement");
        for track in project.tracks.values_mut() {
            track.clips.remove(&extra);
        }
    }
    assert_eq!(
        placement_ids.len(),
        2,
        "fixture must have exactly two clips"
    );

    let harness = boot(&project);
    let ui = harness.port.ui();
    ui.set_show_lower_dock(false);
    ui.set_last_edit_surface("arrangement".into());
    ui.invoke_focus_shortcut_layer();
    let handled = ui.invoke_key_action(
        "a".into(),
        false,
        !cfg!(target_os = "macos"),
        false,
        cfg!(target_os = "macos"),
    );
    assert!(handled, "arrangement Ctrl+A must be accepted");
    assert_eq!(
        ui.get_selected_clip_ulids().row_count(),
        2,
        "Ctrl+A must select both arrangement clips"
    );

    let selection_status = ui.get_status_selection().to_string();
    assert!(
        selection_status.contains("2 个片段"),
        "Ctrl+A multi-select status must disclose two clips: {selection_status}"
    );
    assert!(
        !selection_status.contains("选区 无"),
        "status must not claim no selection while two clips are selected: {selection_status}"
    );
    assert_eq!(ui.get_region_count(), 2, "inspector must report two clips");
    assert!(
        ui.get_region_title().to_string().contains("多选"),
        "inspector title must disclose multi-selection: {}",
        ui.get_region_title()
    );
    assert!(
        ui.get_region_detail().to_string().contains("已选 2 个片段"),
        "inspector detail must disclose selected clip count: {}",
        ui.get_region_detail()
    );

    // Every zone toggle (top-bar inspector/sound-library button, keyboard I,
    // clip matrix, lower dock, control room) must leave the selection cell
    // untouched and must never leak the old internal layout debug string.
    for zone in [
        "browser",
        "inspector",
        "clipmatrix",
        "clip-matrix",
        "lower",
        "right",
        "control-room",
    ] {
        if matches!(zone, "browser" | "inspector") {
            ui.set_show_left_inspector(!ui.get_show_left_inspector());
        }
        ui.invoke_zone_toggle(zone.into());
        let status = ui.get_status_selection().to_string();
        assert_eq!(
            status, selection_status,
            "zone toggle {zone} must not overwrite selection cell"
        );
        for debug_field in ["区域 ", "检查器=", "片段矩阵=", "下坞=", "控制室="] {
            assert!(
                !status.contains(debug_field),
                "zone toggle {zone} leaked internal layout debug text {debug_field:?}: {status}"
            );
        }
    }
    assert_eq!(
        ui.get_selected_clip_ulids().row_count(),
        2,
        "zone toggles must not alter the clip selection"
    );
    let _ = harness.undo;
}
